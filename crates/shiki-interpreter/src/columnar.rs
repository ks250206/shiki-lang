//! Host kernels for the columnar loops of `std.data` (ADR 0329).
//!
//! `std/data.shiki` gives each heavy loop its own private function whose
//! Shiki body defines the result; JavaScript runs those bodies. The
//! evaluator, which also runs native and WASI programs, calls the kernel
//! here instead: the same steps in one pass over packed columns, without a
//! value per cell. A kernel that meets a representation it does not know
//! returns `None`, and the Shiki body runs.
use crate::array::{Buffer, Kind, Nullable, Validity, option_payload};
use crate::value::{VALUE_DEPTH_LIMIT, Value};
use shiki_syntax::{Diagnostic, Fallible, Literal, Span};
use std::{borrow::Cow, collections::HashMap, sync::Arc};

const PREFIX: &str = "std::data::";

const KERNELS: &[&str] = &[
    "all_present",
    "any_missing",
    "missing_count",
    "all_finite",
    "present_values",
    "take_values",
    "outer_take_values",
    "mask_indices",
    "first_indices",
    "split_missing",
    "string_groups",
    "int_groups",
    "bucket_counts",
    "present_counts",
    "int_means",
    "int_totals",
    "float_totals",
    "string_join_index",
    "int_join_index",
];

/// Whether the linked function `name` is a kernel of `std.data`, which the
/// compiled loops of the evaluator must call rather than inline.
pub(crate) fn is_kernel(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .is_some_and(|base| KERNELS.contains(&base))
}

/// Run the kernel for the linked function `name`, if it is one and knows
/// its arguments' representation.
#[inline]
pub(crate) fn call(name: &str, args: &[Value], span: Span) -> Option<Fallible<Value>> {
    let base = name.strip_prefix(PREFIX)?;
    run(base, args, span)
}

#[inline(never)]
fn run(base: &str, args: &[Value], span: Span) -> Option<Fallible<Value>> {
    Some(match base {
        "all_present" => all_present(&args[0], span)?,
        "any_missing" => {
            let col = Col::new(&args[0])?;
            Ok(boolean(match col.repr {
                Repr::Nullable(n) => n.null_count() > 0,
                Repr::Values(_) => (0..col.len).any(|i| !col.present(i)),
            }))
        }
        "missing_count" => {
            let col = Col::new(&args[0])?;
            let n = match col.repr {
                Repr::Nullable(n) => n.null_count(),
                Repr::Values(_) => (0..col.len).filter(|&i| !col.present(i)).count(),
            };
            Ok(int(n as i64))
        }
        "all_finite" => {
            let col = Col::new(&args[0])?;
            let mut ok = true;
            for i in 0..col.len {
                if let Some(x) = col.float(i)?
                    && !x.is_finite()
                {
                    ok = false;
                    break;
                }
            }
            Ok(boolean(ok))
        }
        "present_values" => present_values(&args[0], span)?,
        "take_values" => take_values(&args[0], &args[1], false, span)?,
        "outer_take_values" => take_values(&args[0], &args[1], true, span)?,
        "mask_indices" => {
            let mask = words(&args[0], Kind::Bool)?;
            let out = (0..mask.len() as u64)
                .filter(|&i| mask[i as usize] != 0)
                .collect();
            Ok(ints(out))
        }
        "first_indices" => {
            let n = integer(&args[0])?.max(0) as u64;
            Ok(ints((0..n).collect()))
        }
        "split_missing" => {
            let col = Col::new(&args[0])?;
            let (mut present, mut nulls) = (Vec::new(), Vec::new());
            match col.repr {
                Repr::Nullable(n) if n.valid.is_none() => present = (0..col.len as u64).collect(),
                _ => {
                    for i in 0..col.len {
                        if col.present(i) {
                            present.push(i as u64);
                        } else {
                            nulls.push(i as u64);
                        }
                    }
                }
            }
            tuple(vec![ints(present), ints(nulls)], span)
        }
        "string_groups" => string_groups(&args[0], span)?,
        "int_groups" => int_groups(&args[0], span)?,
        "bucket_counts" => {
            let buckets = words(&args[0], Kind::Int)?;
            let mut counts = vec![0u64; groups(&args[1], buckets.len())?];
            for &j in buckets.iter() {
                if (j as i64) >= 0 {
                    *counts.get_mut(j as usize)? += 1;
                }
            }
            Ok(ints(counts))
        }
        "present_counts" => {
            let col = Col::new(&args[0])?;
            let buckets = words(&args[1], Kind::Int)?;
            let mut counts = vec![0u64; groups(&args[2], buckets.len())?];
            if buckets.len() > col.len {
                return None;
            }
            for (i, &j) in buckets.iter().enumerate() {
                if (j as i64) >= 0 && col.present(i) {
                    *counts.get_mut(j as usize)? += 1;
                }
            }
            Ok(ints(counts))
        }
        "int_means" => {
            let col = Col::new(&args[0])?;
            let buckets = words(&args[1], Kind::Int)?;
            let size = groups(&args[2], buckets.len())?;
            if buckets.len() > col.len {
                return None;
            }
            let mut counts = vec![0i64; size];
            let mut real: Vec<Option<f64>> = vec![None; size];
            for (i, &j) in buckets.iter().enumerate() {
                let j = j as i64;
                if j < 0 {
                    continue;
                }
                let Some(v) = col.int(i)? else { continue };
                let j = usize::try_from(j).ok().filter(|&j| j < size)?;
                mean_step(&mut real[j], &mut counts[j], v as f64);
            }
            floats_opt(real, span)?
        }
        "int_totals" => {
            let col = Col::new(&args[0])?;
            let buckets = words(&args[1], Kind::Int)?;
            let size = groups(&args[2], buckets.len())?;
            let op = aggregate(&args[3])?;
            if buckets.len() > col.len {
                return None;
            }
            let mut whole: Vec<Option<i64>> = vec![None; size];
            for (i, &j) in buckets.iter().enumerate() {
                let j = j as i64;
                if j < 0 {
                    continue;
                }
                let Some(v) = col.int(i)? else { continue };
                let slot = whole.get_mut(usize::try_from(j).ok()?)?;
                match op {
                    Op::Sum => match slot.unwrap_or(0).checked_add(v) {
                        Some(total) => *slot = Some(total),
                        None => return Some(result(Err("integer sum overflow"), span)),
                    },
                    Op::Min | Op::Max => {
                        let old = slot.unwrap_or(v);
                        let better = (op == Op::Max && v > old) || (op == Op::Min && v < old);
                        *slot = Some(if better { v } else { old });
                    }
                    // `int_totals` is called with Sum, Min and Max only;
                    // the Shiki body handles any other.
                    Op::Mean | Op::Count => return None,
                }
            }
            ints_opt(whole, span)?.and_then(|v| result(Ok(v), span))
        }
        "float_totals" => {
            let col = Col::new(&args[0])?;
            let buckets = words(&args[1], Kind::Int)?;
            let size = groups(&args[2], buckets.len())?;
            let op = aggregate(&args[3])?;
            if buckets.len() > col.len {
                return None;
            }
            let mut real: Vec<Option<f64>> = vec![None; size];
            let mut counts = vec![0i64; if op == Op::Mean { size } else { 0 }];
            for (i, &j) in buckets.iter().enumerate() {
                let j = j as i64;
                if j < 0 {
                    continue;
                }
                let Some(x) = col.float(i)? else { continue };
                let j = usize::try_from(j).ok().filter(|&j| j < size)?;
                let slot = &mut real[j];
                match op {
                    Op::Mean => mean_step(slot, &mut counts[j], x),
                    Op::Sum => *slot = Some(slot.unwrap_or(0.0) + x),
                    Op::Min | Op::Max | Op::Count => {
                        let old = slot.unwrap_or(x);
                        let better = (op == Op::Max && x > old) || (op == Op::Min && x < old);
                        *slot = Some(if better { x } else { old });
                    }
                }
            }
            floats_opt(real, span)?
        }
        "string_join_index" => join_index(&args[0], &args[1], &args[2], &args[3], span, |c, i| {
            c.str(i).map(|k| k.map(Key::Str))
        })?,
        "int_join_index" => join_index(&args[0], &args[1], &args[2], &args[3], span, |c, i| {
            c.int(i).map(|k| k.map(Key::Int))
        })?,
        _ => return None,
    })
}

/// One step of the running mean of `int_means` and `float_totals`.
#[inline]
fn mean_step(slot: &mut Option<f64>, count: &mut i64, x: f64) {
    *count += 1;
    let old = slot.unwrap_or(x);
    let n = *count as f64;
    let avg = if (x < 0.0) != (old < 0.0) {
        old * (1.0 - 1.0 / n) + x / n
    } else {
        old + (x - old) / n
    };
    *slot = Some(avg);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Op {
    Sum,
    Count,
    Min,
    Max,
    Mean,
}

fn aggregate(v: &Value) -> Option<Op> {
    let Value::Variant(tag, items, _) = v else {
        return None;
    };
    if !items.is_empty() {
        return None;
    }
    let tag = tag.as_str();
    Some(match tag.rsplit("::").next().unwrap_or(tag) {
        "Sum" => Op::Sum,
        "Count" => Op::Count,
        "Min" => Op::Min,
        "Max" => Op::Max,
        "Mean" => Op::Mean,
        _ => return None,
    })
}

// ---- Reading columns ----

/// An `Array[Option[T]]` argument: a nullable buffer or boxed options.
struct Col<'a> {
    repr: Repr<'a>,
    len: usize,
    depth: usize,
}

#[derive(Clone, Copy)]
enum Repr<'a> {
    Nullable(&'a Nullable),
    Values(&'a [Value]),
}

impl<'a> Col<'a> {
    fn new(v: &'a Value) -> Option<Self> {
        let Value::Array(buffer, depth) = v else {
            return None;
        };
        let repr = match buffer {
            Buffer::Nullable(n) => Repr::Nullable(n),
            Buffer::Values(vs) => Repr::Values(vs),
            Buffer::Bytes(_) | Buffer::Dense(_) | Buffer::Packed(_) => return None,
        };
        Some(Self {
            repr,
            len: buffer.len(),
            depth: *depth,
        })
    }
    #[inline]
    fn present(&self, i: usize) -> bool {
        match self.repr {
            Repr::Nullable(n) => n.is_present(i),
            Repr::Values(vs) => matches!(option_payload(&vs[i]), Ok(Some(_))),
        }
    }
    /// The payload of slot `i` as a borrowed value, when boxed.
    #[inline]
    fn boxed(&self, i: usize) -> Option<Option<&'a Value>> {
        match self.repr {
            Repr::Nullable(n) => match &n.inner {
                Buffer::Values(vs) => Some(n.is_present(i).then(|| &vs[i])),
                _ => None,
            },
            Repr::Values(vs) => option_payload(&vs[i]).ok(),
        }
    }
    /// The `Int` in slot `i`; `None` (outer) when it is no `Int`.
    #[inline]
    fn int(&self, i: usize) -> Option<Option<i64>> {
        if let Repr::Nullable(n) = self.repr
            && let Buffer::Packed(p) = &n.inner
        {
            return (p.kind == Kind::Int).then(|| n.is_present(i).then(|| p.data[i] as i64));
        }
        match self.boxed(i)? {
            None => Some(None),
            Some(Value::Lit(Literal::Int(x))) => Some(Some(*x)),
            Some(_) => None,
        }
    }
    #[inline]
    fn float(&self, i: usize) -> Option<Option<f64>> {
        if let Repr::Nullable(n) = self.repr
            && let Buffer::Packed(p) = &n.inner
        {
            return (p.kind == Kind::Float)
                .then(|| n.is_present(i).then(|| f64::from_bits(p.data[i])));
        }
        match self.boxed(i)? {
            None => Some(None),
            Some(Value::Lit(Literal::Float(x))) => Some(Some(*x)),
            Some(_) => None,
        }
    }
    #[inline]
    fn str(&self, i: usize) -> Option<Option<&'a str>> {
        match self.boxed(i)? {
            None => Some(None),
            Some(Value::Lit(Literal::String(s))) => Some(Some(s)),
            Some(_) => None,
        }
    }
}

/// The words of an array of scalars of `kind`.
fn words(v: &Value, kind: Kind) -> Option<Cow<'_, [u64]>> {
    match v {
        Value::Array(Buffer::Packed(p), _) if p.kind == kind => Some(Cow::Borrowed(&p.data)),
        Value::Array(Buffer::Values(vs), _) => vs
            .iter()
            .map(|x| Kind::scalar(x).and_then(|(k, w)| (k == kind).then_some(w)))
            .collect::<Option<Vec<_>>>()
            .map(Cow::Owned),
        _ => None,
    }
}

/// The number of groups, `Groups.size`. A field that a program changed
/// to a negative or huge number takes the Shiki body, which reports it.
fn groups(v: &Value, rows: usize) -> Option<usize> {
    usize::try_from(integer(v)?)
        .ok()
        .filter(|&n| n <= rows.max(1 << 24))
}

fn integer(v: &Value) -> Option<i64> {
    match v {
        Value::Lit(Literal::Int(n)) => Some(*n),
        _ => None,
    }
}

// ---- Making values ----

fn int(n: i64) -> Value {
    Value::Lit(Literal::Int(n))
}

fn boolean(b: bool) -> Value {
    Value::Lit(Literal::Bool(b))
}

fn ints(words: Vec<u64>) -> Value {
    Value::Array(Buffer::packed(Kind::Int, words), 1)
}

/// `inner_depth` counts the input array, so it is also the maximum
/// depth of a mapped `Some(x)`. Collecting those adds one more layer.
fn nullable(
    inner: Buffer,
    valid: Option<Vec<u64>>,
    inner_depth: usize,
    span: Span,
) -> Option<Fallible<Value>> {
    let buffer = Buffer::nullable(inner, valid)?;
    if buffer.is_empty() {
        return Some(Ok(Value::Array(buffer, 1)));
    }
    let option_depth = inner_depth.max(1);
    // Both the option and its enclosing array must fit in the depth budget.
    if option_depth >= VALUE_DEPTH_LIMIT {
        return Some(Err(Diagnostic::new(
            "SHK-R005",
            span,
            "value depth limit exceeded",
        )));
    }
    Some(Ok(Value::Array(buffer, option_depth + 1)))
}

fn packed_opt(
    kind: Kind,
    slots: impl ExactSizeIterator<Item = Option<u64>>,
    span: Span,
) -> Option<Fallible<Value>> {
    let mut words = Vec::with_capacity(slots.len());
    let mut valid = Validity::default();
    for slot in slots {
        valid.push(slot.is_some());
        words.push(slot.unwrap_or(0));
    }
    nullable(Buffer::packed(kind, words), valid.finish(), 1, span)
}

fn ints_opt(xs: Vec<Option<i64>>, span: Span) -> Option<Fallible<Value>> {
    packed_opt(Kind::Int, xs.into_iter().map(|x| x.map(|n| n as u64)), span)
}

fn floats_opt(xs: Vec<Option<f64>>, span: Span) -> Option<Fallible<Value>> {
    packed_opt(
        Kind::Float,
        xs.into_iter().map(|x| x.map(f64::to_bits)),
        span,
    )
}

fn tuple(items: Vec<Value>, span: Span) -> Fallible<Value> {
    Value::variant(shiki_syntax::TUPLE, items, span)
}

fn result(r: Result<Value, &str>, span: Span) -> Fallible<Value> {
    match r {
        Ok(v) => Value::wrap("Ok", v, span),
        Err(e) => Value::wrap("Err", Value::Lit(Literal::String(e.into())), span),
    }
}

// ---- Kernels ----

/// `values.iter().map(Some).collect()`: the same storage with every slot
/// present, in O(1).
fn all_present(v: &Value, span: Span) -> Option<Fallible<Value>> {
    // A struct of arrays (ADR 0109) takes the Shiki body.
    let Value::Array(buffer, depth) = v else {
        return None;
    };
    nullable(buffer.clone(), None, *depth, span)
}

fn present_values(v: &Value, span: Span) -> Option<Fallible<Value>> {
    let col = Col::new(v)?;
    if col.len == 0 {
        return Some(Value::wrap("Some", v.clone(), span));
    }
    Some(match col.repr {
        // Every slot present: `inner` holds no placeholder.
        Repr::Nullable(n) if n.null_count() == 0 => {
            let depth = col.depth.saturating_sub(1).max(1);
            Value::wrap("Some", Value::Array(n.inner.clone(), depth), span)
        }
        Repr::Nullable(_) => Ok(Value::none()),
        Repr::Values(vs) => {
            let mut out = Vec::with_capacity(vs.len());
            for x in vs.iter() {
                match option_payload(x).ok()? {
                    Some(x) => out.push(x.clone()),
                    None => return Some(Ok(Value::none())),
                }
            }
            Value::array(out, span).and_then(|a| Value::wrap("Some", a, span))
        }
    })
}

/// `values[i]` for each index (missing for a negative one when `outer`).
fn take_values(v: &Value, idx: &Value, outer: bool, span: Span) -> Option<Fallible<Value>> {
    let col = Col::new(v)?;
    let indices = words(idx, Kind::Int)?;
    // Out of bounds traps in the Shiki body with its own message.
    let bad = |&w: &u64| {
        let i = w as i64;
        (i < 0 && !outer) || (i >= 0 && i as usize >= col.len)
    };
    if indices.iter().any(bad) {
        return None;
    }
    let present = |w: u64| (w as i64) >= 0 && col.present(w as usize);
    match col.repr {
        Repr::Nullable(n) => {
            let mut valid = Validity::default();
            for &w in indices.iter() {
                valid.push(present(w));
            }
            let inner = match &n.inner {
                Buffer::Packed(p) => Buffer::packed(
                    p.kind,
                    indices
                        .iter()
                        .map(|&w| {
                            if (w as i64) < 0 {
                                0
                            } else {
                                p.data[w as usize]
                            }
                        })
                        .collect(),
                ),
                inner => Buffer::Values(Arc::new(
                    indices
                        .iter()
                        .map(|&w| {
                            if (w as i64) < 0 {
                                Value::Lit(Literal::Unit)
                            } else {
                                inner.item(w as usize)
                            }
                        })
                        .collect(),
                )),
            };
            let inner_depth = col.depth.saturating_sub(1).max(1);
            nullable(inner, valid.finish(), inner_depth, span)
        }
        Repr::Values(vs) => {
            let out: Vec<Value> = indices
                .iter()
                .map(|&w| {
                    if (w as i64) < 0 {
                        Value::none()
                    } else {
                        vs[w as usize].clone()
                    }
                })
                .collect();
            let depth = if out.is_empty() { 1 } else { col.depth.max(2) };
            Some(Ok(Value::Array(Buffer::Values(Arc::new(out)), depth)))
        }
    }
}

fn string_groups(v: &Value, span: Span) -> Option<Fallible<Value>> {
    let col = Col::new(v)?;
    let mut index: HashMap<&str, u64> = HashMap::new();
    let mut firsts: Vec<Value> = Vec::new();
    let mut buckets: Vec<u64> = Vec::with_capacity(col.len);
    for i in 0..col.len {
        match col.str(i)? {
            Some(k) => {
                let b = *index.entry(k).or_insert_with(|| {
                    firsts.push(Value::Lit(Literal::String(k.into())));
                    firsts.len() as u64 - 1
                });
                buckets.push(b);
            }
            None => buckets.push(-1i64 as u64),
        }
    }
    // Share the texts of the column rather than copying them.
    if let Repr::Nullable(n) = col.repr
        && let Buffer::Values(vs) = &n.inner
    {
        let mut seen = 0;
        for (i, &b) in buckets.iter().enumerate() {
            if b as usize == seen {
                firsts[seen] = vs[i].clone();
                seen += 1;
                if seen == firsts.len() {
                    break;
                }
            }
        }
    }
    let keys = nullable(Buffer::Values(Arc::new(firsts)), None, 1, span)?;
    Some(keys.and_then(|keys| tuple(vec![keys, ints(buckets)], span)))
}

fn int_groups(v: &Value, span: Span) -> Option<Fallible<Value>> {
    let col = Col::new(v)?;
    let mut index: HashMap<i64, u64> = HashMap::new();
    let mut firsts: Vec<u64> = Vec::new();
    let mut buckets: Vec<u64> = Vec::with_capacity(col.len);
    for i in 0..col.len {
        match col.int(i)? {
            Some(k) => {
                let b = *index.entry(k).or_insert_with(|| {
                    firsts.push(k as u64);
                    firsts.len() as u64 - 1
                });
                buckets.push(b);
            }
            None => buckets.push(-1i64 as u64),
        }
    }
    let keys = nullable(Buffer::packed(Kind::Int, firsts), None, 1, span)?;
    Some(keys.and_then(|keys| tuple(vec![keys, ints(buckets)], span)))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Key<'a> {
    Str(&'a str),
    Int(i64),
}

/// `string_join_index` and `int_join_index`.
fn join_index<'a>(
    a: &'a Value,
    b: &'a Value,
    outer: &Value,
    cap: &Value,
    span: Span,
    key: impl Fn(&Col<'a>, usize) -> Option<Option<Key<'a>>>,
) -> Option<Fallible<Value>> {
    let (a, b) = (Col::new(a)?, Col::new(b)?);
    let Value::Lit(Literal::Bool(outer)) = *outer else {
        return None;
    };
    let cap = integer(cap)?;
    // The head of each key's chain of right rows, in right order, and its
    // length.
    let mut index: HashMap<Key<'a>, (i64, i64)> = HashMap::new();
    let mut next = vec![-1i64; b.len];
    for i in (0..b.len).rev() {
        if let Some(k) = key(&b, i)? {
            let entry = index.entry(k).or_insert((-1, 0));
            next[i] = entry.0;
            *entry = (i as i64, entry.1 + 1);
        }
    }
    let mut n: i64 = 0;
    for i in 0..a.len {
        let matches = key(&a, i)?.and_then(|k| index.get(&k)).map_or(0, |e| e.1);
        n += if matches == 0 && outer { 1 } else { matches };
        if n > cap {
            return Some(result(
                Err(format!("join exceeds {cap} rows").as_str()),
                span,
            ));
        }
    }
    let mut li: Vec<u64> = Vec::with_capacity(n as usize);
    let mut ri: Vec<u64> = Vec::with_capacity(n as usize);
    let mut aligned = true;
    for i in 0..a.len {
        let before = li.len();
        if let Some(k) = key(&a, i)? {
            let mut j = index.get(&k).map_or(-1, |e| e.0);
            while j >= 0 {
                li.push(i as u64);
                ri.push(j as u64);
                j = next[j as usize];
            }
        }
        if outer && before == li.len() {
            li.push(i as u64);
            ri.push(-1i64 as u64);
        }
        if li.len() != before + 1 {
            aligned = false;
        }
    }
    let triple = match tuple(vec![ints(li), ints(ri), boolean(aligned)], span) {
        Ok(t) => t,
        Err(e) => return Some(Err(e)),
    };
    Some(result(Ok(triple), span))
}
