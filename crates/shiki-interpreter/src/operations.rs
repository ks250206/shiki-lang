//! Common operations for the reference evaluator and ahead-of-time runtime.
use crate::array::{Buffer, Kind};
use crate::value::{Key, Pipeline, Source, Stage, Value, ValueMap};
use shiki_syntax::{Diagnostic, Dtype, Literal, Span, Width};
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashSet},
    sync::Arc,
};

const UNIT: Value = Value::Lit(Literal::Unit);
const TUPLE_TAG: crate::value::Tag = crate::value::Tag::from_static(shiki_syntax::TUPLE);

#[inline(always)]
fn take_arg(args: &mut [Value], index: usize) -> Value {
    std::mem::replace(&mut args[index], UNIT)
}

fn take_all(args: &mut [Value]) -> Vec<Value> {
    args.iter_mut()
        .map(|v| std::mem::replace(v, UNIT))
        .collect()
}

/// The lookups and updates of a map: `get`, `get_or`, `contains_key`,
/// `insert`, `remove`, `update` and `upsert`. An update changes the map in
/// place unless another value shares it (ADR 0105), and `upsert` finds
/// the key once.
fn map_access<M: Operations>(
    vm: &mut M,
    base: Value,
    op: &str,
    args: &mut [Value],
    span: Span,
) -> Result<Value, M::Error> {
    let Value::Map(m, _) = &base else {
        unreachable!("checked map")
    };
    Ok(match op {
        "get" => match m.get(&Key::into_key(take_arg(args, 0))) {
            Some(v) => Value::wrap("Some", v.clone(), span)?,
            None => Value::none(),
        },
        "__key" | "__value" => take_arg(args, 0),
        // The value that the following `update` replaces. The result of its
        // callback counts for the depth, and this value does not.
        "__seed" => {
            let mut out = base;
            let Value::Map(map, _) = &mut out else {
                unreachable!("checked map")
            };
            let key = Key::into_key(take_arg(args, 0));
            if !map.contains_key(&key) {
                Arc::make_mut(map).insert(key, take_arg(args, 1));
            }
            out
        }
        "__entry" => match m.get(&Key::into_key(args[0].clone())) {
            Some(v) => v.clone(),
            None => {
                return Err(Diagnostic::new(
                    "SHK-R007",
                    span,
                    format!("key {} not found in Map", args[0]),
                )
                .into());
            }
        },
        "get_or" => {
            let key = Key::into_key(take_arg(args, 0));
            let default = take_arg(args, 1);
            m.get(&key).cloned().unwrap_or(default)
        }
        "contains_key" => {
            let key = Key::into_key(take_arg(args, 0));
            Value::Lit(Literal::Bool(m.contains_key(&key)))
        }
        "insert" => {
            let mut out = base;
            let key = take_arg(args, 0);
            let val = take_arg(args, 1);
            out.map_insert_in_place(key, val, span)?;
            out
        }
        "remove" => {
            let mut out = base;
            out.map_remove_in_place(take_arg(args, 0), span)?;
            out
        }
        _ => {
            let key = Key::into_key(take_arg(args, 0));
            let (default, f) = if op == "upsert" {
                (Some(take_arg(args, 1)), take_arg(args, 2))
            } else {
                (None, take_arg(args, 1))
            };
            let mut out = base;
            let Value::Map(map, depth) = &mut out else {
                unreachable!("checked map")
            };
            // `update` of a missing key returns the map unchanged, and
            // still shared.
            if default.is_none() && !map.contains_key(&key) {
                return Ok(out);
            }
            if let Some(value) = Arc::make_mut(map)
                .upsert_with(key, default, |old| vm.apply(&f, vec![old.clone()], span))?
            {
                *depth = (*depth).max(Value::depth(std::iter::once(value), span)?);
            }
            out
        }
    })
}

pub(super) fn optional(value: Option<Value>, span: Span) -> Result<Value, Diagnostic> {
    match value {
        Some(v) => Value::wrap("Some", v, span),
        None => Ok(Value::none()),
    }
}

/// `count_ones`, `rotate_left`, `bit` and the other width-aware integer
/// bit methods. Every target shares shiki_syntax::bit_method.
fn bit_method(base: &Value, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    use shiki_syntax::BitOutcome;
    let n = args.first().map_or(0, Value::integer);
    let flag = args.get(1).is_some_and(Value::truth);
    let outcome = match base {
        Value::Lit(Literal::Int(x)) => shiki_syntax::bit_method(*x, op, n, flag).map(|r| match r {
            BitOutcome::Int(c) => BitOutcome::Int(c),
            BitOutcome::Bool(b) => BitOutcome::Bool(b),
            BitOutcome::Value(v) => BitOutcome::Value(Literal::Int(v)),
        }),
        Value::Lit(Literal::Fixed(x)) => x.bit_method(op, n, flag).map(|r| match r {
            BitOutcome::Int(c) => BitOutcome::Int(c),
            BitOutcome::Bool(b) => BitOutcome::Bool(b),
            BitOutcome::Value(v) => BitOutcome::Value(Literal::Fixed(Box::new(v))),
        }),
        _ => unreachable!("checked integer receiver"),
    };
    Ok(Value::Lit(
        match outcome.ok_or_else(|| Diagnostic::new("SHK-R001", span, "bit index out of range"))? {
            BitOutcome::Int(c) => Literal::Int(c),
            BitOutcome::Bool(b) => Literal::Bool(b),
            BitOutcome::Value(v) => v,
        },
    ))
}

fn overflow(span: Span) -> Diagnostic {
    Diagnostic::new("SHK-R001", span, "integer overflow")
}

fn radix_arg(arg: &Value, span: Span) -> Result<u32, Diagnostic> {
    let r = arg.integer();
    if !(2..=36).contains(&r) {
        return Err(Diagnostic::new(
            "SHK-R007",
            span,
            "invalid radix: expected 2..=36",
        ));
    }
    Ok(r as u32)
}

/// An exponent for a fixed-width power. A count beyond u32 keeps its parity,
/// which alone decides the result for a base of -1, 0 or 1.
fn exponent(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(if n % 2 == 0 { u32::MAX - 1 } else { u32::MAX })
}

/// Integer helpers of every width (ADR 0115): wrapping, saturating,
/// Euclidean and checked forms, `signum`, `to_string_radix`, and `abs` and
/// `pow` at a fixed width. Overflow traps with SHK-R001 unless checked.
/// Non-negative gcd and lcm; None when the result leaves Int (ADR 0137).
fn gcd_lcm(op: &str, x: i64, y: i64) -> Option<i64> {
    let (mut a, mut b) = (x.unsigned_abs(), y.unsigned_abs());
    while b != 0 {
        (a, b) = (b, a % b);
    }
    if op == "gcd" {
        return i64::try_from(a).ok();
    }
    if a == 0 {
        return Some(0);
    }
    (x.unsigned_abs() / a)
        .checked_mul(y.unsigned_abs())
        .and_then(|n| i64::try_from(n).ok())
}

/// `wrapping_add`, `saturating_add` and the checked arithmetic of an Int.
fn integer_arithmetic(x: i64, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    let y = args[0].integer();
    let result = match op {
        "wrapping_add" => return Ok(Value::Lit(Literal::Int(x.wrapping_add(y)))),
        "saturating_add" => return Ok(Value::Lit(Literal::Int(x.saturating_add(y)))),
        "checked_add" => x.checked_add(y),
        "checked_sub" => x.checked_sub(y),
        "checked_mul" => x.checked_mul(y),
        "checked_div" => x.checked_div(y),
        "checked_rem" => x.checked_rem(y),
        _ => unreachable!("checked Int method"),
    };
    optional(result.map(|v| Value::Lit(Literal::Int(v))), span)
}

fn integer_method(base: &Value, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    let int = |n: i64| Value::Lit(Literal::Int(n));
    let fixed = |n: shiki_syntax::Fixed| Value::Lit(Literal::Fixed(Box::new(n)));
    match base {
        Value::Lit(Literal::Int(x)) => {
            let x = *x;
            let y = || args[0].integer();
            let euclid = |f: fn(i64, i64) -> Option<i64>| {
                if y() == 0 {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                f(x, y()).map(int).ok_or_else(|| overflow(span))
            };
            Ok(match op {
                "wrapping_sub" => int(x.wrapping_sub(y())),
                "wrapping_mul" => int(x.wrapping_mul(y())),
                "saturating_sub" => int(x.saturating_sub(y())),
                "saturating_mul" => int(x.saturating_mul(y())),
                "wrapping_neg" => int(x.wrapping_neg()),
                "signum" => int(x.signum()),
                "rem_euclid" => euclid(i64::checked_rem_euclid)?,
                "div_euclid" => euclid(i64::checked_div_euclid)?,
                // ADR 0137: None for a negative/zero argument or a result
                // outside Int instead of a trap.
                "isqrt" => optional((x >= 0).then(|| int(x.isqrt())), span)?,
                "ilog2" => optional((x > 0).then(|| int(i64::from(x.ilog2()))), span)?,
                "ilog10" => optional((x > 0).then(|| int(i64::from(x.ilog10()))), span)?,
                "abs_diff" => optional(i64::try_from(x.abs_diff(y())).ok().map(int), span)?,
                "gcd" | "lcm" => optional(gcd_lcm(op, x, y()).map(int), span)?,
                "is_power_of_two" => Value::Lit(Literal::Bool(x > 0 && x & (x - 1) == 0)),
                "checked_neg" => optional(x.checked_neg().map(int), span)?,
                "checked_abs" => optional(x.checked_abs().map(int), span)?,
                "checked_pow" => optional(
                    (y() >= 0)
                        .then(|| shiki_syntax::checked_int_pow(x, y()))
                        .flatten()
                        .map(int),
                    span,
                )?,
                "to_string_radix" => Value::Lit(Literal::String(
                    shiki_syntax::radix_digits(
                        x < 0,
                        u128::from(x.unsigned_abs()),
                        radix_arg(&args[0], span)?,
                    )
                    .into(),
                )),
                _ => unreachable!("checked Int method"),
            })
        }
        Value::Lit(Literal::Fixed(x)) => {
            let x = **x;
            Ok(match op {
                "wrapping_neg" | "signum" | "abs" => {
                    fixed(x.unary(op).ok_or_else(|| overflow(span))?)
                }
                "checked_neg" => optional(x.checked_neg().map(fixed), span)?,
                "checked_abs" => optional(x.unary(op).map(fixed), span)?,
                "pow" | "checked_pow" => {
                    let n = args[0].integer();
                    let power = (n >= 0).then(|| x.checked_pow(exponent(n))).flatten();
                    if op == "checked_pow" {
                        optional(power.map(fixed), span)?
                    } else if n < 0 {
                        return Err(Diagnostic::new(
                            "SHK-R007",
                            span,
                            "negative integer exponent",
                        ));
                    } else {
                        fixed(power.ok_or_else(|| overflow(span))?)
                    }
                }
                "to_string_radix" => Value::Lit(Literal::String(
                    x.to_string_radix(radix_arg(&args[0], span)?).into(),
                )),
                _ => unreachable!("checked fixed-width method"),
            })
        }
        _ => unreachable!("checked integer receiver"),
    }
}

/// A copy of `range` of an array, keeping packed storage packed.
fn sub_array(xs: &Buffer, range: std::ops::Range<usize>, span: Span) -> Result<Value, Diagnostic> {
    Ok(match xs {
        Buffer::Bytes(d) => Value::Array(
            Buffer::Bytes(std::sync::Arc::new(d.slice(range.start, range.end))),
            1,
        ),
        Buffer::Dense(p) => Value::Array(p.slice(range), 1),
        Buffer::Packed(p) => Value::Array(Buffer::packed(p.kind, p.data[range].to_vec()), 1),
        Buffer::Values(items) => Value::array(items[range].to_vec(), span)?,
        Buffer::Nullable(n) => Value::array(range.map(|i| n.item(i)).collect(), span)?,
    })
}

/// The consuming Array updates of ADR 0115 on the receiver's own storage:
/// in place when uniquely owned, otherwise copied once (ADR 0105). An
/// index outside the array traps with SHK-R007, as `xs[i] = x` does.
fn array_update(
    mut xs: Buffer,
    depth: usize,
    op: &str,
    args: &mut [Value],
    span: Span,
) -> Result<Value, Diagnostic> {
    let len = xs.len();
    let index = |v: &Value, limit: usize| {
        let i = v.integer();
        usize::try_from(i)
            .ok()
            .filter(|&j| j < limit)
            .ok_or_else(|| {
                Diagnostic::new(
                    "SHK-R007",
                    span,
                    format!("index {i} out of bounds for length {len}"),
                )
            })
    };
    Ok(match op {
        "pop" if len == 0 => optional(None, span)?,
        "pop" => {
            let last = xs.remove(len - 1);
            let rest = Value::Array(xs, depth);
            let pair = Value::tagged_array(TUPLE_TAG, [last, rest], span)?;
            Value::wrap("Some", pair, span)?
        }
        "insert" => {
            let i = index(&args[0], len + 1)?;
            let item = take_arg(args, 1);
            let depth = depth.max(Value::depth(std::iter::once(&item), span)?);
            xs.insert(i, item);
            Value::Array(xs, depth)
        }
        // ADR 0143: `xs[i] = x` as an expression.
        "set" => {
            let i = args[0].integer();
            let item = take_arg(args, 1);
            let mut out = Value::Array(xs, depth);
            out.replace_item(i, item, span)?;
            out
        }
        "remove_at" => {
            let i = index(&args[0], len)?;
            xs.remove(i);
            Value::Array(xs, depth)
        }
        "swap" => {
            let (i, j) = (index(&args[0], len)?, index(&args[1], len)?);
            xs.swap(i, j);
            Value::Array(xs, depth)
        }
        "rotate_left" | "rotate_right" => {
            if len > 0 {
                // Modular, like Int.rotate_left: a negative count turns the
                // other way. The remainder lies in 0..len.
                let k = args[0].integer().rem_euclid(len as i64) as usize;
                xs.rotate(k, op == "rotate_left");
            }
            Value::Array(xs, depth)
        }
        _ => unreachable!("checked Array update"),
    })
}

pub(super) fn text_arg(args: &[Value]) -> &str {
    let Value::Lit(Literal::String(s)) = &args[0] else {
        unreachable!("checked String argument")
    };
    s
}

fn relative_path(s: &str) -> bool {
    !s.contains(['\\', ':', '\0']) && s.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

/// The F64 elements of an array as packed words. A float tracked by an
/// active derivative is detached, and the derivative reports it.
fn floats(xs: &Buffer) -> std::borrow::Cow<'_, [u64]> {
    match xs {
        Buffer::Packed(p) => std::borrow::Cow::Borrowed(&p.data),
        Buffer::Values(vs) => {
            if vs.iter().any(|v| matches!(v, Value::Tracked(..))) {
                crate::autodiff::unsupported();
            }
            vs.iter()
                .map(|v| v.float().expect("checked F64 array").to_bits())
                .collect()
        }
        Buffer::Bytes(_) | Buffer::Dense(_) | Buffer::Nullable(_) => {
            unreachable!("checked F64 array")
        }
    }
}

fn array_arg(v: &Value) -> &Buffer {
    let Value::Array(xs, _) = v else {
        unreachable!("checked array argument")
    };
    xs
}

fn has_tracked_buf(xs: &Buffer) -> bool {
    matches!(xs, Buffer::Values(vs) if vs.iter().any(|v| matches!(v, Value::Tracked(..))))
}

fn bulk_tracked(xs: &Buffer, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    let bad = |message: String| Diagnostic::new("SHK-R007", span, message);
    let check_same = |a: usize, b: usize| -> Result<usize, Diagnostic> {
        if a != b {
            return Err(bad(format!("array lengths differ: {a} and {b}")));
        }
        Ok(a)
    };
    let check_rows = |nx: i64, len: usize| -> Result<(usize, usize), Diagnostic> {
        if nx <= 0 || !len.is_multiple_of(nx as usize) {
            return Err(bad(format!("invalid grid width {nx} for {len} elements")));
        }
        let w = nx as usize;
        Ok((w, len / w))
    };
    let offset = |d: i64, n: usize| -> isize {
        if d > n as i64 {
            n as isize
        } else if d < -(n as i64) {
            -(n as isize)
        } else {
            d as isize
        }
    };
    let n = xs.len();
    let out: Vec<Value> = match op {
        "add" | "sub" | "mul" | "div" => {
            let ys = array_arg(&args[0]);
            check_same(n, ys.len())?;
            let bin = match op {
                "add" => "+",
                "sub" => "-",
                "mul" => "*",
                _ => "/",
            };
            (0..n)
                .map(|i| crate::autodiff::binary(bin, &xs.item(i), &ys.item(i)))
                .collect()
        }
        "scale" => (0..n)
            .map(|i| crate::autodiff::binary("*", &xs.item(i), &args[0]))
            .collect(),
        "add_scaled" => {
            let ys = array_arg(&args[1]);
            check_same(n, ys.len())?;
            (0..n)
                .map(|i| {
                    let prod = crate::autodiff::binary("*", &args[0], &ys.item(i));
                    crate::autodiff::binary("+", &xs.item(i), &prod)
                })
                .collect()
        }
        "shift" => {
            let k = offset(args[0].integer(), n);
            (0..n)
                .map(|i| {
                    let j = i as isize + k;
                    if j >= 0 && (j as usize) < n {
                        xs.item(j as usize)
                    } else {
                        args[1].clone()
                    }
                })
                .collect()
        }
        "shift2d" => {
            let (w, ny) = check_rows(args[0].integer(), n)?;
            let dx = offset(args[1].integer(), w);
            let dy = offset(args[2].integer(), ny);
            let mut res = Vec::with_capacity(n);
            for y in 0..ny {
                for x in 0..w {
                    let r = y as isize + dy;
                    let q = x as isize + dx;
                    if r >= 0 && (r as usize) < ny && q >= 0 && (q as usize) < w {
                        res.push(xs.item(r as usize * w + q as usize));
                    } else {
                        res.push(args[3].clone());
                    }
                }
            }
            res
        }
        "roll2d" => {
            let (w, ny) = check_rows(args[0].integer(), n)?;
            let mut res = Vec::with_capacity(n);
            if n > 0 {
                let sx = args[1].integer().rem_euclid(w as i64) as usize;
                let sy = args[2].integer().rem_euclid(ny as i64) as usize;
                for y in 0..ny {
                    for x in 0..w {
                        res.push(xs.item(((y + sy) % ny) * w + (x + sx) % w));
                    }
                }
            }
            res
        }
        "stencil2d" => {
            let (w, ny) = check_rows(args[0].integer(), n)?;
            let weights = array_arg(&args[1]);
            if weights.len() != 9 {
                return Err(bad(format!(
                    "expected 9 stencil weights, got {}",
                    weights.len()
                )));
            }
            let wv: Vec<Value> = (0..9).map(|k| weights.item(k)).collect();
            let mut res = Vec::with_capacity(n);
            for y in 0..ny {
                for x in 0..w {
                    if x == 0 || y == 0 || x + 1 == w || y + 1 == ny {
                        res.push(args[2].clone());
                        continue;
                    }
                    let mut sum: Option<Value> = None;
                    for (k, weight) in wv.iter().enumerate() {
                        if !matches!(weight, Value::Tracked(..)) && weight.float() == Some(0.0) {
                            continue;
                        }
                        let dy = (k / 3) as isize - 1;
                        let dx = (k % 3) as isize - 1;
                        let cell =
                            xs.item((y as isize + dy) as usize * w + (x as isize + dx) as usize);
                        let term = crate::autodiff::binary("*", weight, &cell);
                        sum = Some(match sum {
                            Some(acc) => crate::autodiff::binary("+", &acc, &term),
                            None => term,
                        });
                    }
                    res.push(sum.unwrap_or(Value::Lit(Literal::Float(0.0))));
                }
            }
            res
        }
        _ => {
            let a = array_arg(&args[0]);
            let b = array_arg(&args[1]);
            check_same(a.len(), b.len())?;
            check_same(n, a.len())?;
            (0..n)
                .map(|i| {
                    if matches!(xs.item(i), Value::Lit(Literal::Bool(true))) {
                        a.item(i)
                    } else {
                        b.item(i)
                    }
                })
                .collect()
        }
    };
    Value::array(out, span)
}

/// Bulk `Array[F64]` methods and `Array[Bool].select` (ADR 0090).
fn bulk(xs: &Buffer, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    use crate::bulk as k;
    let tracked = has_tracked_buf(xs)
        || args.iter().any(|v| match v {
            Value::Tracked(..) => true,
            Value::Array(buf, _) => has_tracked_buf(buf),
            _ => false,
        });
    if tracked {
        return bulk_tracked(xs, op, args, span);
    }
    let float = |i: usize| args[i].float().expect("checked F64 argument");
    let out = f64::to_bits;
    let words = match op {
        "add" | "sub" | "mul" | "div" => {
            k::zip(&*floats(xs), &*floats(array_arg(&args[0])), op, out)
        }
        "scale" => Ok(k::scale(&*floats(xs), float(0), out)),
        "add_scaled" => k::add_scaled(&*floats(xs), float(0), &*floats(array_arg(&args[1])), out),
        "shift" => Ok(k::shift(&*floats(xs), args[0].integer(), float(1), out)),
        "shift2d" => k::shift2d(
            &*floats(xs),
            args[0].integer(),
            args[1].integer(),
            args[2].integer(),
            float(3),
            out,
        ),
        "roll2d" => k::roll2d(
            &*floats(xs),
            args[0].integer(),
            args[1].integer(),
            args[2].integer(),
            out,
        ),
        "stencil2d" => k::stencil2d(
            &*floats(xs),
            args[0].integer(),
            &*floats(array_arg(&args[1])),
            float(2),
            out,
        ),
        _ => {
            let mask = (0..xs.len())
                .map(|i| matches!(xs.item(i), Value::Lit(Literal::Bool(true))))
                .collect::<Vec<_>>();
            k::select(
                &mask,
                &*floats(array_arg(&args[0])),
                &*floats(array_arg(&args[1])),
                out,
            )
        }
    }
    .map_err(|message| Diagnostic::new("SHK-R007", span, message))?;
    Ok(Value::Array(Buffer::packed(Kind::Float, words), 1))
}

/// `a op b` when either operand is an array (ADR 0107): `+ - * /` and
/// `< <= > >=` element by element, with a scalar operand broadcast. Packed
/// F64 arrays use the bulk kernels; every other element (integers with
/// their overflow checks, quantities, tracked floats, nested rows) goes
/// through the scalar operator. Lengths that differ are `SHK-R007`.
pub(crate) fn elementwise(a: Value, op: &str, b: Value, span: Span) -> Result<Value, Diagnostic> {
    use crate::bulk as k;
    let words = |r: Result<Vec<u64>, String>| {
        r.map_err(|message| Diagnostic::new("SHK-R007", span, message))
    };
    let ordering = matches!(op, "<" | "<=" | ">" | ">=");
    let pack = |data: Vec<u64>| {
        let kind = if ordering { Kind::Bool } else { Kind::Float };
        Value::Array(Buffer::packed(kind, data), 1)
    };
    let float_words = |x: &Buffer| match x {
        Buffer::Packed(p) if p.kind == Kind::Float => Some(p.clone()),
        _ => None,
    };
    match (&a, &b) {
        (Value::Array(x, _), Value::Array(y, _)) => {
            if let (Some(p), Some(q)) = (float_words(x), float_words(y)) {
                let data = if ordering {
                    words(k::pairwise(
                        &p.data[..],
                        &q.data[..],
                        k::ordering(op),
                        u64::from,
                    ))?
                } else {
                    words(k::pairwise(
                        &p.data[..],
                        &q.data[..],
                        k::arithmetic(op),
                        f64::to_bits,
                    ))?
                };
                return Ok(pack(data));
            }
            if x.len() != y.len() {
                return Err(Diagnostic::new(
                    "SHK-R007",
                    span,
                    format!("array lengths differ: {} and {}", x.len(), y.len()),
                ));
            }
            let items = (0..x.len())
                .map(|i| x.item(i).binary(op, y.item(i), span))
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            Value::array(items, span)
        }
        (Value::Array(x, _), s) | (s, Value::Array(x, _)) => {
            let left = matches!(b, Value::Array(..));
            if let (Some(p), Value::Lit(Literal::Float(c))) = (float_words(x), s) {
                let data = if ordering {
                    k::broadcast(&p.data[..], *c, left, k::ordering(op), u64::from)
                } else {
                    k::broadcast(&p.data[..], *c, left, k::arithmetic(op), f64::to_bits)
                };
                return Ok(pack(data));
            }
            let items = (0..x.len())
                .map(|i| {
                    if left {
                        s.clone().binary(op, x.item(i), span)
                    } else {
                        x.item(i).binary(op, s.clone(), span)
                    }
                })
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            Value::array(items, span)
        }
        _ => unreachable!("checked elementwise operands"),
    }
}

/// `-xs`: every element negated (ADR 0107).
pub(crate) fn negate_all(xs: &Buffer, span: Span) -> Result<Value, Diagnostic> {
    if let Buffer::Packed(p) = xs
        && p.kind == Kind::Float
    {
        let data = p
            .data
            .iter()
            .map(|w| (-f64::from_bits(*w)).to_bits())
            .collect();
        return Ok(Value::Array(Buffer::packed(Kind::Float, data), 1));
    }
    let items = (0..xs.len())
        .map(|i| xs.item(i).unary("-", span))
        .collect::<Result<Vec<_>, Diagnostic>>()?;
    Value::array(items, span)
}

/// The rows of a matrix value (an array of row arrays).
fn rows_of(xs: &Buffer) -> Vec<Buffer> {
    (0..xs.len())
        .map(|i| match xs.item(i) {
            Value::Array(row, _) => row,
            _ => unreachable!("checked matrix row"),
        })
        .collect()
}

/// `v.dot(w)` (ADR 0107): the products summed from the first, left to right.
fn dot(xs: &Buffer, ys: &Buffer, span: Span) -> Result<Value, Diagnostic> {
    if let (Buffer::Packed(p), Buffer::Packed(q)) = (xs, ys)
        && p.kind == Kind::Float
        && q.kind == Kind::Float
    {
        let sum = crate::bulk::dot(&p.data[..], &q.data[..])
            .map_err(|message| Diagnostic::new("SHK-R007", span, message))?;
        return Ok(Value::Lit(Literal::Float(sum)));
    }
    if xs.len() != ys.len() {
        return Err(Diagnostic::new(
            "SHK-R007",
            span,
            format!("array lengths differ: {} and {}", xs.len(), ys.len()),
        ));
    }
    let mut sum: Option<Value> = None;
    for i in 0..xs.len() {
        let term = xs.item(i).binary("*", ys.item(i), span)?;
        sum = Some(match sum {
            None => term,
            Some(s) => s.binary("+", term, span)?,
        });
    }
    Ok(sum.unwrap_or(Value::Lit(Literal::Float(0.0))))
}

/// Methods of vectors and matrices (ADR 0107), whose values are arrays and
/// arrays of rows. Shapes were checked at compile time.
fn sized(xs: &Buffer, op: &str, args: &[Value], span: Span) -> Result<Value, Diagnostic> {
    let int = |n: usize| Value::Lit(Literal::Int(n as i64));
    Ok(match op {
        "rows" => int(xs.len()),
        "cols" => int(rows_of(xs).first().map_or(0, Buffer::len)),
        "dot" => dot(xs, array_arg(&args[0]), span)?,
        "sum" => {
            let mut sum = xs.item(0);
            for i in 1..xs.len() {
                sum = sum.binary("+", xs.item(i), span)?;
            }
            sum
        }
        "transpose" => {
            let rows = rows_of(xs);
            let cols = rows.first().map_or(0, Buffer::len);
            let out = (0..cols)
                .map(|j| Value::array(rows.iter().map(|r| r.item(j)).collect(), span))
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            Value::array(out, span)?
        }
        "mul_vec" => {
            let v = array_arg(&args[0]);
            let out = rows_of(xs)
                .iter()
                .map(|r| dot(r, v, span))
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            Value::array(out, span)?
        }
        _ => {
            // matmul: column j of the argument meets each row.
            let other = rows_of(array_arg(&args[0]));
            let cols = other.first().map_or(0, Buffer::len);
            let columns = (0..cols)
                .map(|j| Buffer::from(other.iter().map(|r| r.item(j)).collect::<Vec<_>>()))
                .collect::<Vec<_>>();
            let out = rows_of(xs)
                .iter()
                .map(|r| {
                    let row = columns
                        .iter()
                        .map(|c| dot(r, c, span))
                        .collect::<Result<Vec<_>, Diagnostic>>()?;
                    Value::array(row, span)
                })
                .collect::<Result<Vec<_>, Diagnostic>>()?;
            Value::array(out, span)?
        }
    })
}

/// `xs.is_permutation_of(ys)` (ADR 0083): equal lengths and a one-to-one
/// pairing of elements that are `==`. An element that is not equal to
/// itself (a NaN, or a value containing one) pairs with nothing.
pub(crate) fn permutation(xs: &Buffer, ys: &Buffer) -> bool {
    if xs.len() != ys.len() {
        return false;
    }
    if let (Buffer::Packed(a), Buffer::Packed(b)) = (xs, ys)
        && a.kind == b.kind
    {
        // Equal words are equal values, except that -0.0 == +0.0 and a NaN
        // equals nothing.
        let float = a.kind == Kind::Float;
        let sorted = |words: &[u64]| {
            let mut keys = Vec::with_capacity(words.len());
            for &w in words {
                if float {
                    let x = f64::from_bits(w);
                    if x.is_nan() {
                        return None;
                    }
                    keys.push(if x == 0.0 { 0 } else { w });
                } else {
                    keys.push(w);
                }
            }
            keys.sort_unstable();
            Some(keys)
        };
        return matches!((sorted(&a.data), sorted(&b.data)), (Some(x), Some(y)) if x == y);
    }
    let text = |b: &Buffer| -> Option<Vec<String>> {
        (0..b.len())
            .map(|i| match b.item(i) {
                Value::Lit(Literal::String(s)) => Some(s.into_string()),
                _ => None,
            })
            .collect()
    };
    if let (Some(mut a), Some(mut b)) = (text(xs), text(ys)) {
        a.sort_unstable();
        b.sort_unstable();
        return a == b;
    }
    // Any other element type: pair each element with an unused equal one.
    // `==` is an equivalence on the values equal to themselves, so the
    // choice of partner never matters.
    let mut unused: Vec<Value> = (0..ys.len()).map(|i| ys.item(i)).collect();
    for i in 0..xs.len() {
        let x = xs.item(i);
        match unused.iter().position(|y| &x == y) {
            Some(j) => {
                unused.swap_remove(j);
            }
            None => return false,
        }
    }
    true
}

#[inline]
fn cmp_f64(x: f64, y: f64) -> Ordering {
    if x.is_nan() || y.is_nan() {
        x.is_nan().cmp(&y.is_nan())
    } else {
        x.total_cmp(&y)
    }
}

// Floating-point NaN signs and payloads are not portable across targets.
// Group all NaNs last; total_cmp retains -0 before +0 for finite values.
pub(super) fn order(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        // Ordered keys (ADR 0091): tuples compare field by field from the
        // left; std.order.Reverse inverts the wrapped key's order.
        (Value::Variant(tag, xs, _), Value::Variant(_, ys, _)) if tag == shiki_syntax::TUPLE => xs
            .iter()
            .zip(ys.iter())
            .map(|(x, y)| order(x, y))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| xs.len().cmp(&ys.len())),
        (Value::Variant(tag, xs, _), Value::Variant(tag2, ys, _))
            if shiki_syntax::is_reverse(tag)
                && shiki_syntax::is_reverse(tag2)
                && xs.len() == 1
                && ys.len() == 1 =>
        {
            order(&ys[0], &xs[0])
        }
        // Arrays compare element by element; None orders before Some
        // (ADR 0115), as in Rust.
        (Value::Array(xs, _), Value::Array(ys, _)) => (0..xs.len().min(ys.len()))
            .map(|i| order(&xs.item(i), &ys.item(i)))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| xs.len().cmp(&ys.len())),
        (Value::Variant(tag, xs, _), Value::Variant(tag2, ys, _))
            if matches!(tag.as_str(), "Some" | "None")
                && matches!(tag2.as_str(), "Some" | "None") =>
        {
            match (xs.first(), ys.first()) {
                (Some(x), Some(y)) => order(x, y),
                (x, y) => x.is_some().cmp(&y.is_some()),
            }
        }
        (Value::Lit(Literal::Int(x)), Value::Lit(Literal::Int(y))) => x.cmp(y),
        (Value::Lit(Literal::Bool(x)), Value::Lit(Literal::Bool(y))) => x.cmp(y),
        (Value::Lit(Literal::Char(x)), Value::Lit(Literal::Char(y))) => x.cmp(y),
        (Value::Lit(Literal::Fixed(x)), Value::Lit(Literal::Fixed(y))) => x.cmp(y),
        (Value::Lit(Literal::Narrow(_, x)), Value::Lit(Literal::Narrow(_, y))) => cmp_f64(*x, *y),
        (Value::Lit(Literal::String(x)), Value::Lit(Literal::String(y))) => x.cmp(y),
        (Value::StrView(x), Value::StrView(y)) => x.as_str().cmp(y.as_str()),
        (x, y) if x.float().is_some() => cmp_f64(x.float().unwrap(), y.float().unwrap()),
        _ => Key::from_value(a).cmp(&Key::from_value(b)),
    }
}

// Sort indices rather than copying guest values on every merge. Callback
// traps propagate immediately; even a non-transitive callback cannot panic
// in a host sort. The JS backend uses the same order of comparisons.
fn sort_by<E>(
    xs: &[Value],
    mut compare: impl FnMut(&Value, &Value) -> Result<i64, E>,
) -> Result<Vec<Value>, E> {
    let order = sort_indices(xs.len(), |a, b| compare(&xs[a], &xs[b]))?;
    Ok(order.into_iter().map(|i| xs[i].clone()).collect())
}

pub fn sort_indices<E>(
    len: usize,
    mut compare: impl FnMut(usize, usize) -> Result<i64, E>,
) -> Result<Vec<usize>, E> {
    let mut order: Vec<usize> = (0..len).collect();
    let mut scratch = Vec::with_capacity(len);
    let mut width = 1;
    while width < len {
        for run in order.chunks(width * 2) {
            let (mut left, mut right) = run.split_at(width.min(run.len()));
            while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
                if compare(a, b)? <= 0 {
                    scratch.push(a);
                    left = &left[1..];
                } else {
                    scratch.push(b);
                    right = &right[1..];
                }
            }
            scratch.extend_from_slice(left);
            scratch.extend_from_slice(right);
        }
        std::mem::swap(&mut order, &mut scratch);
        scratch.clear();
        width *= 2;
    }
    Ok(order)
}

/// `(key, item)` pairs in key order, stable, through `Ord` hooks when a key
/// is of a nominal type (ADR 0104).
fn sort_pairs<M: Operations>(
    vm: &mut M,
    mut pairs: Vec<(Value, Value)>,
    span: Span,
) -> Result<Vec<(Value, Value)>, M::Error> {
    if !pairs.iter().any(|(k, _)| crate::hooks::hooked(k)) {
        pairs.sort_by(|(a, _), (b, _)| order(a, b));
        return Ok(pairs);
    }
    let order = sort_indices(pairs.len(), |a, b| {
        crate::hooks::compare(vm, &pairs[a].0, &pairs[b].0, span).map(|o| o as i64)
    })?;
    Ok(order.into_iter().map(|i| pairs[i].clone()).collect())
}

/// `top_k` and friends over keys of a nominal type: rank every element by
/// its key through `Ord` hooks, then keep the first k (ADR 0104).
fn best_by_hooks<M: Operations>(
    vm: &mut M,
    op: &str,
    k: usize,
    pairs: Vec<(Value, Value)>,
    span: Span,
) -> Result<Value, M::Error> {
    let top = op.starts_with("top");
    let order = sort_indices(pairs.len(), |a, b| -> Result<i64, M::Error> {
        let o = crate::hooks::compare(vm, &pairs[a].0, &pairs[b].0, span)?;
        let o = if top { o.reverse() } else { o };
        Ok(o.then(a.cmp(&b)) as i64)
    })?;
    Ok(Value::array(
        order
            .into_iter()
            .take(k)
            .map(|i| pairs[i].1.clone())
            .collect(),
        span,
    )?)
}

/// One candidate of `top_k`/`bottom_k` (ADR 0091). Ranks order the better
/// key first and, among equal keys, the earlier element first, so the
/// result never depends on the heap's internal layout.
struct Ranked {
    key: Value,
    serial: usize,
    item: Value,
    top: bool,
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> Ordering {
        let by_key = order(&self.key, &other.key);
        let by_key = if self.top { by_key.reverse() } else { by_key };
        by_key.then(self.serial.cmp(&other.serial))
    }
}
impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}
impl Eq for Ranked {}

/// The k best elements seen so far. The max-heap's root is the worst kept
/// rank, so each offer costs O(log k) and memory stays O(k).
struct Best {
    heap: std::collections::BinaryHeap<Ranked>,
    k: usize,
    top: bool,
    serial: usize,
}

impl Best {
    fn new(op: &str, k: usize, hint: usize) -> Self {
        Self {
            heap: std::collections::BinaryHeap::with_capacity(k.min(hint)),
            k,
            top: op.starts_with("top"),
            serial: 0,
        }
    }
    fn offer(&mut self, key: Value, item: Value) {
        let entry = Ranked {
            key,
            serial: self.serial,
            item,
            top: self.top,
        };
        self.serial += 1;
        if self.heap.len() < self.k {
            self.heap.push(entry);
        } else if let Some(mut worst) = self.heap.peek_mut()
            && entry < *worst
        {
            *worst = entry;
        }
    }
    /// The kept candidates in insertion order, as `(key, item)` pairs.
    fn drain(self) -> Vec<(Value, Value)> {
        let mut kept: Vec<Ranked> = self.heap.into_vec();
        kept.sort_by_key(|r| r.serial);
        kept.into_iter().map(|r| (r.key, r.item)).collect()
    }
    fn finish(self, span: Span) -> Result<Value, Diagnostic> {
        let items = self.heap.into_sorted_vec();
        Value::array(items.into_iter().map(|r| r.item).collect(), span)
    }
}

/// Consecutive runs of `==` keys for `group_by_key` (ADR 0091).
fn group(groups: &mut Vec<(Value, Vec<Value>)>, key: Value, item: Value) {
    match groups.last_mut() {
        Some((last, items)) if *last == key => items.push(item),
        _ => groups.push((key, vec![item])),
    }
}

fn groups(groups: Vec<(Value, Vec<Value>)>, span: Span) -> Result<Value, Diagnostic> {
    let mut out = Vec::with_capacity(groups.len());
    for (key, items) in groups {
        let items = Value::array(items, span)?;
        out.push(Value::variant(shiki_syntax::TUPLE, vec![key, items], span)?);
    }
    Value::array(out, span)
}

/// Every group of `group_by` in key order, items in input order (ADR 0359).
#[allow(clippy::mutable_key_type)] // see `unique`
fn group_map(all: BTreeMap<Key, Vec<Value>>, span: Span) -> Result<Value, Diagnostic> {
    let mut map = ValueMap::with_capacity(all.len());
    for (key, items) in all {
        map.insert(key, Value::array(items, span)?);
    }
    let depth = Value::depth(map.raw_values(), span)?;
    Ok(Value::Map(Arc::new(map), depth))
}

fn parts(yes: Vec<Value>, no: Vec<Value>, span: Span) -> Result<Value, Diagnostic> {
    let pair = vec![Value::array(yes, span)?, Value::array(no, span)?];
    Value::variant(shiki_syntax::TUPLE, pair, span)
}

/// Methods of a `String`. `len` and `get` use the counts cached in the
/// text, so a loop over `0..<s.len()` with `s.get(i)` is linear.
pub fn string_method(
    text: &shiki_syntax::Text,
    op: &str,
    args: &[Value],
    span: Span,
) -> Result<Value, Diagnostic> {
    let s: &str = text;
    if matches!(op, "as_view" | "view") {
        return crate::views::of_string(text, op, args, span);
    }
    if let Some(w) = Width::conversion(op) {
        return optional(
            w.parse(s, 10)
                .map(|x| Value::Lit(Literal::Fixed(Box::new(x)))),
            span,
        );
    }
    Ok(match op {
        "to_string" => Value::Lit(Literal::String(text.clone())),
        "len" => Value::Lit(Literal::Int(text.char_len() as i64)),
        "byte_len" => Value::Lit(Literal::Int(s.len() as i64)),
        "is_empty" => Value::Lit(Literal::Bool(s.is_empty())),
        "get" => {
            let ch = usize::try_from(args[0].integer())
                .ok()
                .and_then(|i| text.char_at(i));
            optional(ch.map(|v| Value::Lit(Literal::Char(v))), span)?
        }
        // The text caches its char count and last position, so ASCII text
        // is sliced in O(1) and a scan in amortized O(1) per call
        // (ADR 0227).
        "substring" => {
            let range = usize::try_from(args[0].integer())
                .ok()
                .zip(usize::try_from(args[1].integer()).ok());
            let part = range.and_then(|(start, end)| text.char_slice(start, end));
            optional(part.map(|s| Value::Lit(Literal::String(s.into()))), span)?
        }
        "lines" => Value::array(
            s.lines()
                .map(|line| Value::Lit(Literal::String(line.into())))
                .collect(),
            span,
        )?,
        "to_f64" => optional(
            s.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite())
                .map(|x| Value::Lit(Literal::Float(x))),
            span,
        )?,
        "file_name" | "parent" | "join_path" => {
            let result = match op {
                "file_name" if relative_path(s) => s.rsplit('/').next().map(String::from),
                "parent" if relative_path(s) => s.rsplit_once('/').map(|(parent, _)| parent.into()),
                "join_path" if relative_path(s) && relative_path(text_arg(args)) => {
                    Some(format!("{s}/{}", text_arg(args)))
                }
                _ => None,
            };
            optional(result.map(|s| Value::Lit(Literal::String(s.into()))), span)?
        }
        "to_int" => optional(
            s.parse::<i64>().ok().map(|v| Value::Lit(Literal::Int(v))),
            span,
        )?,
        "contains" => Value::Lit(Literal::Bool(s.contains(text_arg(args)))),
        "starts_with" => Value::Lit(Literal::Bool(s.starts_with(text_arg(args)))),
        "ends_with" => Value::Lit(Literal::Bool(s.ends_with(text_arg(args)))),
        "trim" => Value::Lit(Literal::String(s.trim().into())),
        "trim_start" => Value::Lit(Literal::String(s.trim_start().into())),
        "trim_end" => Value::Lit(Literal::String(s.trim_end().into())),
        "trim_matches" => {
            let set = text_arg(args);
            Value::Lit(Literal::String(s.trim_matches(|c| set.contains(c)).into()))
        }
        // ADR 0143: the argument is a set of characters, as in trim_matches.
        "trim_start_matches" | "trim_end_matches" => {
            let set = text_arg(args);
            let rest = if op == "trim_start_matches" {
                s.trim_start_matches(|c| set.contains(c))
            } else {
                s.trim_end_matches(|c| set.contains(c))
            };
            Value::Lit(Literal::String(rest.into()))
        }
        // Non-overlapping occurrences; an empty pattern matches between
        // every pair of characters and at both ends (len + 1).
        "count" => Value::Lit(Literal::Int(s.matches(text_arg(args)).count() as i64)),
        // The forward split, reversed: overlapping separators are matched from
        // the left on every target, so `"aaa".rsplit("aa")` is `["a", ""]`.
        "rsplit" => {
            let mut parts: Vec<_> = s
                .split(text_arg(args))
                .map(|v| Value::Lit(Literal::String(v.into())))
                .collect();
            parts.reverse();
            Value::array(parts, span)?
        }
        "char_indices" | "char_byte_indices" => {
            let mut p = Source::Chars(Arc::from(s)).pipeline();
            Arc::make_mut(&mut p)
                .stages
                .push(if op == "char_byte_indices" {
                    Stage::ByteIndices(0)
                } else {
                    Stage::Enumerate(0)
                });
            Value::Iterator(p, 1)
        }
        "reverse" => Value::Lit(Literal::String(s.chars().rev().collect())),
        "push_char" => {
            let Value::Lit(Literal::Char(c)) = args[0] else {
                unreachable!("checked Char argument")
            };
            let mut out = String::with_capacity(s.len() + c.len_utf8());
            out.push_str(s);
            out.push(c);
            Value::Lit(Literal::String(out.into()))
        }
        "is_ascii" => Value::Lit(Literal::Bool(s.is_ascii())),
        "eq_ignore_case" => Value::Lit(Literal::Bool(crate::basics::eq_ignore_case(
            s,
            text_arg(args),
        ))),
        "strip_prefix" | "strip_suffix" => {
            let rest = if op == "strip_prefix" {
                s.strip_prefix(text_arg(args))
            } else {
                s.strip_suffix(text_arg(args))
            };
            optional(rest.map(|r| Value::Lit(Literal::String(r.into()))), span)?
        }
        "split_once" | "rsplit_once" => {
            let parts = if op == "split_once" {
                s.split_once(text_arg(args))
            } else {
                s.rsplit_once(text_arg(args))
            };
            match parts {
                Some((a, b)) => optional(
                    Some(Value::variant(
                        shiki_syntax::TUPLE,
                        vec![
                            Value::Lit(Literal::String(a.into())),
                            Value::Lit(Literal::String(b.into())),
                        ],
                        span,
                    )?),
                    span,
                )?,
                None => optional(None, span)?,
            }
        }
        "rfind" => optional(
            s.rfind(text_arg(args))
                .map(|i| Value::Lit(Literal::Int(crate::basics::char_count(&s[..i]) as i64))),
            span,
        )?,
        "splitn" => {
            let n = crate::basics::count_limit(args[0].integer(), op, span)?;
            Value::array(
                s.splitn(n, text_arg(&args[1..]))
                    .map(|v| Value::Lit(Literal::String(v.into())))
                    .collect(),
                span,
            )?
        }
        "split" => Value::array(
            s.split(text_arg(args))
                .map(|v| Value::Lit(Literal::String(v.into())))
                .collect(),
            span,
        )?,
        "chars" => Value::Iterator(Source::Chars(Arc::from(s)).pipeline(), 1),
        _ => crate::basics::string(s, op, args, span)?,
    })
}

fn count_arg(arg: &Value, op: &str, span: Span, positive: bool) -> Result<u64, Diagnostic> {
    u64::try_from(arg.integer())
        .ok()
        .filter(|n| !positive || *n > 0)
        .ok_or_else(|| Diagnostic::new("SHK-R007", span, format!("invalid {op} count")))
}

fn unique(xs: &[Value]) -> Vec<Value> {
    unique_indices(xs)
        .into_iter()
        .map(|i| xs[i].clone())
        .collect()
}

/// The index of the first occurrence of each distinct value under `==`.
fn unique_indices(xs: &[Value]) -> Vec<usize> {
    // `Key::Data` orders by immutable structure; the only interior
    // mutability inside a value is the lazy `OnceLock` view of packed arrays.
    #[allow(clippy::mutable_key_type)]
    let mut keys = BTreeSet::new();
    let mut floats = BTreeSet::new();
    let mut result: Vec<usize> = vec![];
    for (i, value) in xs.iter().enumerate() {
        let new = match value {
            Value::Lit(
                Literal::String(_)
                | Literal::Char(_)
                | Literal::Bool(_)
                | Literal::Fixed(_)
                | Literal::Int(_),
            ) => keys.insert(Key::from_value(value)),
            Value::Lit(Literal::Float(n) | Literal::Narrow(_, n)) | Value::Tracked(n, _) => {
                // Match ==: zeros coincide, each NaN is distinct.
                n.is_nan() || floats.insert(if *n == 0.0 { 0 } else { n.to_bits() })
            }
            _ => !result.iter().any(|&j| xs[j] == *value),
        };
        if new {
            result.push(i);
        }
    }
    result
}

/// The interpreter and compiled runtime both remove the active frame
/// before invoking a user handler. Forwarded writes see the outer frame.
pub(crate) enum Console {
    Capture(String),
    Handle(Value),
}

impl Console {
    pub(crate) fn new(args: &[Value]) -> Self {
        match args.get(1) {
            Some(handler) => Self::Handle(handler.clone()),
            None => Self::Capture(String::new()),
        }
    }

    pub(crate) fn write<M: Operations>(
        &mut self,
        machine: &mut M,
        value: &Value,
        newline: bool,
        span: Span,
    ) -> Result<Value, M::Error> {
        let end = if newline { "\n" } else { "" };
        match self {
            Self::Capture(buffer) => {
                // Stream formatting so even a deeply shared collection need
                // not be rendered in full before enforcing the byte limit.
                use std::fmt::{self, Write};
                struct Bounded<'a>(&'a mut String);
                impl Write for Bounded<'_> {
                    fn write_str(&mut self, text: &str) -> fmt::Result {
                        if self.0.len() + text.len() > 65_536 {
                            return Err(fmt::Error);
                        }
                        self.0.push_str(text);
                        Ok(())
                    }
                }
                write!(Bounded(buffer), "{value}{end}").map_err(|_| {
                    Diagnostic::new("SHK-R006", span, "Console.capture exceeds 64 KiB")
                })?;
                Ok(UNIT)
            }
            Self::Handle(handler) => {
                let text = format!("{value}{end}");
                machine.apply(
                    handler,
                    vec![Value::Lit(Literal::String(text.into()))],
                    span,
                )
            }
        }
    }

    #[cfg_attr(target_family = "wasm", allow(dead_code))] // Used by the native backend and its emitted runtime.
    pub(crate) fn write_text<M: Operations>(
        &mut self,
        machine: &mut M,
        text: &str,
        span: Span,
    ) -> Result<Value, M::Error> {
        match self {
            Self::Capture(buffer) => {
                if buffer.len() + text.len() > 65_536 {
                    return Err(Diagnostic::new(
                        "SHK-R006",
                        span,
                        "Console.capture exceeds 64 KiB",
                    )
                    .into());
                }
                buffer.push_str(text);
                Ok(UNIT)
            }
            Self::Handle(handler) => machine.apply(
                handler,
                vec![Value::Lit(Literal::String(text.into()))],
                span,
            ),
        }
    }

    pub(crate) fn finish(self, value: Value, span: Span) -> Result<Value, Diagnostic> {
        match self {
            Self::Capture(text) => Value::variant(
                shiki_syntax::TUPLE,
                vec![value, Value::Lit(Literal::String(text.into()))],
                span,
            ),
            Self::Handle(_) => Ok(value),
        }
    }
}

/// The record a checked constructor built for a literal or `..` update,
/// or the trap of its violated invariant (ADR 0166).
pub fn invariant_result(result: Value, span: Span) -> Result<Value, Diagnostic> {
    match result {
        Value::Variant(tag, fields, _) if tag == "Ok" => Ok(fields[0].clone()),
        Value::Variant(_, fields, _) => Err(Diagnostic::new(
            "SHK-R004",
            span,
            match &fields[0] {
                Value::Lit(Literal::String(message)) => message.to_string(),
                _ => unreachable!("checked constructor message"),
            },
        )),
        _ => unreachable!("checked constructor result"),
    }
}

pub trait Operations: Sized {
    type Error: From<Diagnostic>;
    fn check_cancelled(&self, span: Span) -> Result<(), Self::Error>;
    fn comptime_budget(&self) -> bool {
        false
    }
    fn check_comptime_len(&self, _len: usize, _span: Span) -> Result<(), Self::Error> {
        Ok(())
    }
    fn apply(&mut self, fun: &Value, args: Vec<Value>, span: Span) -> Result<Value, Self::Error>;
    /// Optional fast path for `Array.sort_by` (e.g. compiled comparator in the
    /// interpreter, #270).
    fn sort_by_fast(
        &mut self,
        _xs: &Buffer,
        _cmp: &Value,
        _span: Span,
    ) -> Result<Option<Value>, Self::Error> {
        Ok(None)
    }
    /// A method call with dynamic dispatch, as `base.name(args)` (ADR 0104).
    fn call_method(
        &mut self,
        base: Value,
        name: &str,
        args: Vec<Value>,
        span: Span,
    ) -> Result<Value, Self::Error>;
    /// A built-in arithmetic operator, reached through an operator trait.
    fn arithmetic(
        &mut self,
        left: Value,
        op: &str,
        right: Value,
        span: Span,
    ) -> Result<Value, Self::Error> {
        Ok(left.binary(op, right, span)?)
    }

    // The reference interpreter may grow a small worker stack between nested pulls.
    fn on_stack<T>(f: impl FnOnce() -> T) -> T {
        f()
    }
    type Producer;
    fn producer(
        &self,
        name: &str,
        args: &Arc<std::collections::HashMap<String, Value>>,
        span: Span,
    ) -> Self::Producer;
    fn resume(
        &mut self,
        producer: &mut Self::Producer,
        span: Span,
    ) -> Result<Option<Value>, Self::Error>;
    fn close(&mut self, producer: Self::Producer) -> Result<(), Self::Error>;

    // Each execution engine owns its generator frames and cleanup precedence.
    fn traverse(
        &mut self,
        pipeline: &Pipeline,
        span: Span,
        consume: impl FnMut(&mut Self, Value) -> Result<bool, Self::Error>,
    ) -> Result<(), Self::Error>;

    // Stop before pulling another element whenever a take stage reaches zero.
    fn next_item(
        &mut self,
        stages: &mut [Stage],
        span: Span,
        mut pull: impl FnMut(&mut Self) -> Result<Option<Value>, Self::Error>,
    ) -> Result<Option<Value>, Self::Error> {
        if stages.is_empty() {
            return pull(self);
        }
        'items: while !stages.iter().any(|s| matches!(s, Stage::Take(0))) {
            let Some(mut v) = pull(self)? else { break };
            for stage in stages.iter_mut() {
                match stage {
                    Stage::Map(f) => v = self.apply(f, vec![v], span)?,
                    Stage::Scan(acc, f) => {
                        let prior = std::mem::replace(acc, UNIT);
                        *acc = self.apply(f, vec![prior, v], span)?;
                        v = acc.clone();
                    }
                    Stage::Filter(f) => {
                        if !self.apply(f, vec![v.clone()], span)?.truth() {
                            continue 'items;
                        }
                    }
                    Stage::FilterMap(f) => {
                        let Value::Variant(tag, fields, _) = self.apply(f, vec![v], span)? else {
                            unreachable!("checked Option")
                        };
                        if tag == "None" {
                            continue 'items;
                        }
                        v = fields[0].clone();
                    }
                    Stage::SkipWhile(predicate) => {
                        if let Some(f) = predicate {
                            if self.apply(f, vec![v.clone()], span)?.truth() {
                                continue 'items;
                            }
                            *predicate = None;
                        }
                    }
                    Stage::TakeWhile(f) => {
                        if !self.apply(f, vec![v.clone()], span)?.truth() {
                            break 'items;
                        }
                    }
                    Stage::MapWhile(f) => {
                        let Value::Variant(tag, fields, _) = self.apply(f, vec![v], span)? else {
                            unreachable!("checked Option")
                        };
                        if tag == "None" {
                            break 'items;
                        }
                        v = fields[0].clone();
                    }
                    Stage::StepBy { step, remaining } => {
                        if *remaining != 0 {
                            *remaining -= 1;
                            continue 'items;
                        }
                        *remaining = *step - 1;
                    }
                    Stage::Skip(n) => {
                        if *n > 0 {
                            *n -= 1;
                            continue 'items;
                        }
                    }
                    Stage::Take(n) => *n -= 1,
                    Stage::ByteIndices(i) => {
                        let Value::Lit(Literal::Char(c)) = v else {
                            unreachable!()
                        };
                        let at = *i;
                        *i += c.len_utf8() as i64;
                        v = Value::variant(
                            shiki_syntax::TUPLE,
                            vec![Value::Lit(Literal::Int(at)), v],
                            span,
                        )?;
                    }
                    Stage::Enumerate(i) => {
                        v = Value::variant(
                            shiki_syntax::TUPLE,
                            vec![Value::Lit(Literal::Int(*i)), v],
                            span,
                        )?;
                        *i = i.checked_add(1).ok_or_else(|| {
                            Diagnostic::new("SHK-R001", span, "enumeration overflow")
                        })?;
                    }
                }
            }
            return Ok(Some(v));
        }
        Ok(None)
    }

    fn builtin(
        &mut self,
        base: Value,
        op: &str,
        mut args: Vec<Value>,
        span: Span,
    ) -> Result<Value, Self::Error> {
        self.builtin_slice(base, op, &mut args, span)
    }

    fn builtin_slice(
        &mut self,
        base: Value,
        op: &str,
        args: &mut [Value],
        span: Span,
    ) -> Result<Value, Self::Error> {
        // The Int methods skip the arms below, which reach them last and
        // none of which takes an Int with these names first (#225).
        if let Value::Lit(Literal::Int(x)) = base {
            match op {
                "abs" | "min" | "max" | "pow" => {
                    return Ok(crate::basics::integer(x, op, args, span)?);
                }
                "rem_euclid" | "div_euclid" | "signum" | "wrapping_sub" | "wrapping_mul"
                | "saturating_sub" | "saturating_mul" | "wrapping_neg" | "isqrt" | "ilog2"
                | "ilog10" | "abs_diff" | "gcd" | "lcm" | "is_power_of_two" | "checked_neg"
                | "checked_abs" | "checked_pow" | "to_string_radix" => {
                    return Ok(integer_method(&base, op, args, span)?);
                }
                "wrapping_add" | "saturating_add" | "checked_add" | "checked_sub"
                | "checked_mul" | "checked_div" | "checked_rem" => {
                    return Ok(integer_arithmetic(x, op, args, span)?);
                }
                "bit" | "count_ones" | "count_zeros" | "leading_zeros" | "rotate_left"
                | "rotate_right" | "swap_bytes" | "trailing_zeros" | "with_bit" => {
                    return Ok(bit_method(&base, op, args, span)?);
                }
                "to_string" => return Ok(Value::Lit(Literal::String(x.to_string().into()))),
                _ => {}
            }
        }
        if crate::hooks::is_hook(op) {
            return crate::hooks::builtin(self, base, op, take_all(args), span);
        }
        // The zero-copy views and the methods that make them (ADR 0252).
        if crate::views::handles(&base, op) {
            return Ok(crate::views::method(&base, op, args, span)?);
        }
        // So do map lookups and updates, the string methods and the text of
        // a character or an integer, which collection and text loops call on
        // every step.
        match (&base, op) {
            (
                Value::Map(..),
                "get" | "get_or" | "contains_key" | "insert" | "remove" | "update" | "upsert"
                | "__key" | "__value" | "__entry" | "__seed",
            ) => return map_access(self, base, op, args, span),
            (Value::Lit(Literal::String(s)), _) => {
                return Ok(string_method(s, op, args, span)?);
            }
            (Value::Lit(Literal::Char(c)), "to_string") => {
                return Ok(Value::Lit(Literal::String((*c).into())));
            }
            (Value::Lit(Literal::Int(n)), "to_string") => {
                return Ok(Value::Lit(Literal::String(n.to_string().into())));
            }
            // So do the character methods, the length and the updates of an
            // array, and the value of `Some` and `Ok`.
            (Value::Lit(Literal::Char(c)), _) => {
                return Ok(crate::basics::char_method(*c, op, args, span)?);
            }
            (Value::Array(xs, _), "is_empty") => {
                return Ok(Value::Lit(Literal::Bool(xs.is_empty())));
            }
            (Value::Array(xs, _), "len") => return Ok(Value::Lit(Literal::Int(xs.len() as i64))),
            (
                Value::Array(..),
                "pop" | "insert" | "remove_at" | "swap" | "rotate_left" | "rotate_right" | "set",
            ) => {
                let Value::Array(xs, depth) = base else {
                    unreachable!("checked array")
                };
                return Ok(array_update(xs, depth, op, args, span)?);
            }
            (Value::Variant(tag, _, _), "unwrap") if matches!(tag.as_str(), "Some" | "Ok") => {
                let Value::Variant(_, mut fields, _) = base else {
                    unreachable!("checked variant")
                };
                return Ok(match Arc::get_mut(&mut fields) {
                    Some(fields) => std::mem::replace(&mut fields[0], UNIT),
                    None => fields[0].clone(),
                });
            }
            _ => {}
        }
        Ok(match (&base, op) {
            // A struct without a field of that name is a gradient input (ADR 0165).
            (Value::Record(_, fields, _), _) if fields.contains_key(op) => {
                self.apply(&fields[op], take_all(args), span)?
            }
            (_, "grad" | "value_and_grad" | "hvp" | "second_derivative") => {
                crate::autodiff::differentiate(self, &base, args, op, span)?
            }
            // Each element goes through the callback as an F64; inside grad
            // a tracked element records its own operations (ADR 0165).
            (Value::Data(v), "map") => {
                let mut out = Vec::with_capacity(v.values.len());
                for i in 0..v.values.len() {
                    self.check_cancelled(span)?;
                    out.push(self.apply(&args[0], vec![v.element(i)], span)?);
                }
                v.with_elements(out)
            }
            (Value::Data(v), _) => v.method(op, args, span)?,
            (Value::Tracked(x, _), "to_fixed" | "to_string") => {
                crate::autodiff::unsupported();
                self.builtin_slice(Value::Lit(Literal::Float(*x)), op, args, span)?
            }
            (Value::Lit(_), "to_string") => Value::Lit(Literal::String(base.to_string().into())),
            // Integer and float helpers (ADR 0115).
            (Value::Lit(Literal::Int(_) | Literal::Fixed(_)), _)
                if matches!(
                    (&base, op),
                    (
                        Value::Lit(Literal::Int(_)),
                        "wrapping_sub"
                            | "wrapping_mul"
                            | "saturating_sub"
                            | "saturating_mul"
                            | "rem_euclid"
                            | "div_euclid"
                    ) | (Value::Lit(Literal::Fixed(_)), "abs" | "pow")
                        | (
                            _,
                            "wrapping_neg"
                                | "signum"
                                | "isqrt"
                                | "ilog2"
                                | "ilog10"
                                | "abs_diff"
                                | "gcd"
                                | "lcm"
                                | "is_power_of_two"
                                | "checked_neg"
                                | "checked_abs"
                                | "checked_pow"
                                | "to_string_radix"
                        )
                ) =>
            {
                integer_method(&base, op, args, span)?
            }
            (Value::Lit(Literal::Int(x)), "to_char") => crate::basics::char_from_int(*x, span)?,
            (
                Value::Lit(Literal::Float(x) | Literal::Narrow(_, x)) | Value::Tracked(x, _),
                "is_nan" | "is_infinite",
            ) => Value::Lit(Literal::Bool(if op == "is_nan" {
                x.is_nan()
            } else {
                x.is_infinite()
            })),
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), "to_bits") => {
                if matches!(base, Value::Tracked(..)) {
                    crate::autodiff::unsupported();
                }
                Value::Lit(Literal::Fixed(Box::new(shiki_syntax::Fixed::U64(
                    x.to_bits(),
                ))))
            }
            (Value::Lit(Literal::Int(_) | Literal::Fixed(_)), op)
                if shiki_syntax::BIT_METHODS.contains(&op) =>
            {
                bit_method(&base, op, args, span)?
            }
            (Value::Lit(Literal::Int(x)), "to_f64_round") => {
                let mode = shiki_syntax::Rounding::parse(text_arg(args), span)?;
                Value::Lit(Literal::Float(mode.to_f64(*x)))
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), "to_int_round") => {
                if matches!(base, Value::Tracked(..)) {
                    crate::autodiff::unsupported();
                }
                let mode = shiki_syntax::Rounding::parse(text_arg(args), span)?;
                Value::Lit(Literal::Int(mode.to_int(*x, span)?))
            }
            (Value::Lit(Literal::Int(x)), "to_f64") => Value::Lit(Literal::Float(*x as f64)),
            (Value::Lit(Literal::Int(_) | Literal::String(_)), op)
                if let Some(w) = Width::conversion(op) =>
            {
                let n = match &base {
                    Value::Lit(Literal::Int(x)) => w.from_int(*x),
                    Value::Lit(Literal::String(s)) => w.parse(s, 10),
                    _ => unreachable!(),
                };
                optional(n.map(|x| Value::Lit(Literal::Fixed(Box::new(x)))), span)?
            }
            (Value::Lit(Literal::Fixed(x)), "to_int") => {
                optional(x.to_int().map(|v| Value::Lit(Literal::Int(v))), span)?
            }
            (Value::Lit(Literal::Fixed(x)), "to_f64") => Value::Lit(Literal::Float(x.to_f64())),
            // Between fixed widths, None when the value does not fit (ADR 0143).
            (Value::Lit(Literal::Fixed(x)), op) if let Some(w) = Width::conversion(op) => optional(
                x.convert(w)
                    .map(|y| Value::Lit(Literal::Fixed(Box::new(y)))),
                span,
            )?,
            (Value::Lit(Literal::Fixed(x)), op) => {
                let Value::Lit(Literal::Fixed(y)) = &args[0] else {
                    unreachable!()
                };
                let value = x
                    .binary(op, **y)
                    .map(|n| Value::Lit(Literal::Fixed(Box::new(n))));
                if op.starts_with("checked_") {
                    optional(value, span)?
                } else if matches!(op, "rem_euclid" | "div_euclid") {
                    if y.to_int() == Some(0) {
                        return Err(Diagnostic::new("SHK-R002", span, "division by zero").into());
                    }
                    value.ok_or_else(|| overflow(span))?
                } else {
                    value.expect("wrapping and saturating operations are total")
                }
            }
            (Value::Lit(Literal::Narrow(_, x)), "to_f64") => Value::Lit(Literal::Float(*x)),
            (Value::Lit(Literal::Narrow(_, x)), "is_finite") => {
                Value::Lit(Literal::Bool(x.is_finite()))
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), op)
                if let Some(dtype) = Dtype::conversion(op) =>
            {
                if matches!(base, Value::Tracked(..)) {
                    crate::autodiff::unsupported();
                }
                Value::Lit(Literal::Narrow(dtype, dtype.round(*x)))
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), "is_finite") => {
                Value::Lit(Literal::Bool(x.is_finite()))
            }
            // IEEE 754 totalOrder: -NaN < -Inf < ... < -0 < +0 < ... < +Inf < +NaN.
            (
                Value::Lit(Literal::Float(x) | Literal::Narrow(_, x)) | Value::Tracked(x, _),
                "total_cmp",
            ) => {
                let y = match &args[0] {
                    Value::Lit(Literal::Narrow(_, y)) => *y,
                    other => other.float().expect("checked float argument"),
                };
                Value::Lit(Literal::Int(x.total_cmp(&y) as i64))
            }
            (Value::Lit(Literal::Float(_) | Literal::Narrow(..)) | Value::Tracked(..), "cmp") => {
                let y = match &args[0] {
                    Value::Tracked(y, _) => Value::Lit(Literal::Float(*y)),
                    other => other.clone(),
                };
                let x = match &base {
                    Value::Tracked(x, _) => Value::Lit(Literal::Float(*x)),
                    other => other.clone(),
                };
                Value::Lit(Literal::Int(order(&x, &y) as i64))
            }
            (Value::Array(xs, _), "coordinates") => {
                use shiki_syntax::Numeric;
                // The static array element type already guarantees one dimension.
                let (label, values) = if let Some(Value::Data(first)) = xs.first() {
                    let Numeric::Quantity(unit) = first.spec else {
                        unreachable!()
                    };
                    let nums = xs
                        .iter()
                        .map(|x| {
                            let Value::Data(v) = x else { unreachable!() };
                            Value::Lit(Literal::Float(v.values[0]))
                        })
                        .collect();
                    (unit.to_string(), Value::array(nums, span)?)
                } else {
                    (String::new(), base.clone())
                };
                Value::variant(
                    shiki_syntax::TUPLE,
                    vec![Value::Lit(Literal::String(label.into())), values],
                    span,
                )?
            }
            (Value::Array(xs, _), "fft" | "ifft" | "rfft") => {
                crate::science::fourier(xs, op, span)?
            }
            (Value::Array(xs, _), "window") => {
                let Value::Lit(Literal::String(kind)) = &args[0] else {
                    unreachable!()
                };
                crate::science::window(xs, kind, span)?
            }
            (
                Value::Lit(Literal::Float(_)) | Value::Tracked(..),
                "sin" | "cos" | "sqrt" | "abs" | "exp" | "ln" | "tanh" | "stop_gradient",
            ) => crate::autodiff::function(op, &base),
            (Value::Lit(Literal::Float(x)), "to_fixed") => {
                let n = args[0].integer();
                let text = (x.is_finite() && (0..=18).contains(&n)).then(|| {
                    Value::Lit(Literal::String(
                        format!("{x:.width$}", width = n as usize).into(),
                    ))
                });
                optional(text, span)?
            }
            (Value::Lit(Literal::Int(_) | Literal::Float(_)) | Value::Tracked(..), "format") => {
                crate::basics::numeric_format(&base, text_arg(args), span)?
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), op) => {
                crate::basics::number(&base, *x, op, args, span)?
            }
            (Value::Lit(Literal::Int(x)), "then") => {
                Value::Lit(Literal::Int(if *x == 0 { args[0].integer() } else { *x }))
            }
            (Value::Lit(Literal::Int(x)), "abs" | "min" | "max" | "pow") => {
                crate::basics::integer(*x, op, args, span)?
            }
            (Value::Lit(Literal::Int(x)), op) => integer_arithmetic(*x, op, args, span)?,
            (Value::Lit(Literal::String(s)), op) => string_method(s, op, args, span)?,
            (Value::Lit(Literal::Char(c)), op) => crate::basics::char_method(*c, op, args, span)?,
            (Value::Variant(tag, fields, _), op) => {
                let success = matches!(tag.as_str(), "Ok" | "Some");
                match op {
                    "map" | "and_then" | "filter" if !success => base,
                    "map" | "and_then" | "filter" => {
                        let value = self.apply(&args[0], vec![fields[0].clone()], span)?;
                        match op {
                            "map" => Value::variant(tag, vec![value], span)?,
                            "and_then" => value,
                            _ if value.truth() => base,
                            _ => optional(None, span)?,
                        }
                    }
                    "ok" | "err" => {
                        optional(((op == "ok") == success).then(|| fields[0].clone()), span)?
                    }
                    // ADR 0143.
                    "or" if success => base,
                    "or" => args[0].clone(),
                    "iter" => {
                        let items = if success {
                            vec![fields[0].clone()]
                        } else {
                            vec![]
                        };
                        let (p, d) = Value::array(items, span)?.pipeline();
                        Value::Iterator(p, d)
                    }
                    // Option and Result combinators (ADR 0137, #446).
                    "map_or" if success => self.apply(&args[1], vec![fields[0].clone()], span)?,
                    "map_or" => args[0].clone(),
                    "map_or_else" if success => {
                        self.apply(&args[1], vec![fields[0].clone()], span)?
                    }
                    "map_or_else" => self.apply(&args[0], fields.to_vec(), span)?,
                    "and" if success => take_arg(args, 0),
                    "and" => base,
                    "transpose" => match tag.as_str() {
                        "None" => Value::variant("Ok", vec![optional(None, span)?], span)?,
                        "Some" => match &fields[0] {
                            Value::Variant(inner_tag, inner_fields, _)
                                if inner_tag.as_str() == "Ok" =>
                            {
                                Value::variant(
                                    "Ok",
                                    vec![optional(Some(inner_fields[0].clone()), span)?],
                                    span,
                                )?
                            }
                            _ => fields[0].clone(),
                        },
                        "Err" => optional(Some(base), span)?,
                        "Ok" => match &fields[0] {
                            Value::Variant(inner_tag, inner_fields, _)
                                if inner_tag.as_str() == "Some" =>
                            {
                                optional(
                                    Some(Value::variant(
                                        "Ok",
                                        vec![inner_fields[0].clone()],
                                        span,
                                    )?),
                                    span,
                                )?
                            }
                            _ => optional(None, span)?,
                        },
                        _ => unreachable!("checked transpose receiver"),
                    },
                    "is_some_and" | "is_ok_and" => Value::Lit(Literal::Bool(
                        success && self.apply(&args[0], vec![fields[0].clone()], span)?.truth(),
                    )),
                    "is_err_and" => Value::Lit(Literal::Bool(
                        !success && self.apply(&args[0], vec![fields[0].clone()], span)?.truth(),
                    )),
                    "ok_or_else" if success => Value::variant("Ok", vec![fields[0].clone()], span)?,
                    "ok_or_else" => {
                        let error = self.apply(&args[0], vec![], span)?;
                        Value::variant("Err", vec![error], span)?
                    }
                    "unwrap_err" | "expect_err" if !success => fields[0].clone(),
                    "unwrap_err" | "expect_err" => {
                        let message = if op == "expect_err" {
                            text_arg(args).to_owned()
                        } else {
                            format!(
                                "called unwrap_err on {}",
                                crate::value::unwrap_failed(&base)
                                    .trim_start_matches("called unwrap on ")
                            )
                        };
                        return Err(Diagnostic::new("SHK-R003", span, message).into());
                    }
                    "xor" => {
                        let other =
                            matches!(&args[0], Value::Variant(t, ..) if t.as_str() == "Some");
                        match (success, other) {
                            (true, false) => base,
                            (false, true) => args[0].clone(),
                            _ => optional(None, span)?,
                        }
                    }
                    "zip" => match &args[0] {
                        Value::Variant(t, other, _) if success && t.as_str() == "Some" => {
                            let pair = Value::variant(
                                shiki_syntax::TUPLE,
                                vec![fields[0].clone(), other[0].clone()],
                                span,
                            )?;
                            optional(Some(pair), span)?
                        }
                        _ => optional(None, span)?,
                    },
                    "flatten" if success => fields[0].clone(),
                    "flatten" => base,
                    "or_else" if success => base,
                    "unwrap" | "expect" | "unwrap_or_else" if success => fields[0].clone(),
                    "or_else" | "unwrap_or_else" => self.apply(&args[0], fields.to_vec(), span)?,
                    "unwrap" | "expect" => {
                        let message = if op == "expect" {
                            text_arg(args).to_owned()
                        } else {
                            crate::value::unwrap_failed(&base)
                        };
                        return Err(Diagnostic::new("SHK-R003", span, message).into());
                    }
                    "ok_or" if success => Value::variant("Ok", vec![fields[0].clone()], span)?,
                    "ok_or" => Value::variant("Err", vec![take_arg(args, 0)], span)?,
                    "map_err" if success => base,
                    "map_err" => {
                        let err = self.apply(&args[0], vec![fields[0].clone()], span)?;
                        Value::variant("Err", vec![err], span)?
                    }
                    "is_some" | "is_ok" => Value::Lit(Literal::Bool(success)),
                    "is_none" | "is_err" => Value::Lit(Literal::Bool(!success)),
                    "unwrap_or" if success => fields[0].clone(),
                    "unwrap_or" => take_arg(args, 0),
                    _ => unreachable!("checked variant method"),
                }
            }
            (Value::Array(xs, _), "is_empty") => Value::Lit(Literal::Bool(xs.is_empty())),
            (Value::Map(m, _), "is_empty") => Value::Lit(Literal::Bool(m.is_empty())),
            (Value::Set(s), "is_empty") => Value::Lit(Literal::Bool(s.is_empty())),
            (Value::EnumSet(s), "is_empty") => Value::Lit(Literal::Bool(s.is_empty())),
            (Value::EnumMap(m, _), "is_empty") => Value::Lit(Literal::Bool(m.values.is_empty())),
            (Value::Array(xs, _), "join") => {
                let sep = text_arg(args);
                let mut cap = if xs.len() > 1 {
                    sep.len().saturating_mul(xs.len() - 1)
                } else {
                    0
                };
                for x in xs.iter() {
                    if let Value::Lit(Literal::String(s)) = x {
                        cap = cap.saturating_add(s.len());
                    }
                }
                let mut out = String::with_capacity(cap);
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(sep);
                    }
                    match x {
                        Value::Lit(Literal::String(s)) => out.push_str(s),
                        // Char, Int, F64 and Bool elements as println shows
                        // them (ADR 0143).
                        Value::Lit(_) => out.push_str(&x.to_string()),
                        _ => {}
                    }
                }
                Value::Lit(Literal::String(out.into()))
            }
            // The receiver is consumed: a uniquely owned array (one moved at
            // its last use, ADR 0105) grows in place; a shared one is copied
            // once, without re-deriving the depth or the element kind.
            (
                Value::Array(..),
                "pop" | "insert" | "remove_at" | "swap" | "rotate_left" | "rotate_right" | "set",
            ) => {
                let Value::Array(xs, depth) = base else {
                    unreachable!("checked array")
                };
                array_update(xs, depth, op, args, span)?
            }
            (Value::Array(xs, _), "fill") => {
                let item = take_arg(args, 0);
                Value::array(vec![item; xs.len()], span)?
            }
            (Value::Array(xs, _), "split_at") => {
                let i = args[0].integer();
                let at = usize::try_from(i)
                    .ok()
                    .filter(|&j| j <= xs.len())
                    .ok_or_else(|| {
                        Diagnostic::new(
                            "SHK-R007",
                            span,
                            format!("index {i} out of bounds for length {}", xs.len()),
                        )
                    })?;
                let parts = vec![
                    sub_array(xs, 0..at, span)?,
                    sub_array(xs, at..xs.len(), span)?,
                ];
                Value::variant(shiki_syntax::TUPLE, parts, span)?
            }
            (Value::Array(xs, _), "flatten") => {
                let mut out = Buffer::Values(Arc::new(vec![]));
                let mut depth = 1;
                for row in xs.iter() {
                    let Value::Array(items, d) = row else {
                        unreachable!("checked nested array")
                    };
                    out.extend(items);
                    depth = depth.max(*d);
                }
                Value::Array(out, depth)
            }
            (Value::Array(xs, _), "is_sorted") => {
                let mut sorted = true;
                for i in 1..xs.len() {
                    let (a, b) = (xs.item(i - 1), xs.item(i));
                    let o = if crate::hooks::hooked(&a) {
                        crate::hooks::compare(self, &a, &b, span)?
                    } else {
                        order(&a, &b)
                    };
                    if o.is_gt() {
                        sorted = false;
                        break;
                    }
                }
                Value::Lit(Literal::Bool(sorted))
            }
            (Value::Array(..), "push" | "concat" | "extend") => {
                let mut out = base;
                out.grow_in_place(op, take_arg(args, 0), span)?;
                out
            }
            (Value::Array(xs, _), "slice") => {
                let index = |n: usize| usize::try_from(args[n].integer()).ok();
                let sliced = match (index(0).zip(index(1)), xs) {
                    (Some((start, end)), Buffer::Dense(p)) => (start <= end && end <= p.len())
                        .then(|| Value::Array(p.slice(start..end), 1)),
                    (Some((start, end)), Buffer::Packed(p)) => p
                        .data
                        .get(start..end)
                        .map(|s| Value::Array(Buffer::packed(p.kind, s.to_vec()), 1)),
                    (Some((start, end)), _) => xs
                        .get(start..end)
                        .map(|s| Value::array(s.to_vec(), span))
                        .transpose()?,
                    (None, _) => None,
                };
                optional(sliced, span)?
            }
            (Value::Array(xs, _), "take" | "skip") => {
                // Same count rule as Iterator.take/skip; the count saturates
                // at the length, so the copy never exceeds the receiver.
                let n = usize::try_from(count_arg(&args[0], op, span, false)?)
                    .unwrap_or(usize::MAX)
                    .min(xs.len());
                let range = if op == "take" { 0..n } else { n..xs.len() };
                match xs {
                    Buffer::Packed(p) => {
                        Value::Array(Buffer::packed(p.kind, p.data[range].to_vec()), 1)
                    }
                    Buffer::Values(items) => Value::array(items[range].to_vec(), span)?,
                    Buffer::Bytes(_) | Buffer::Dense(_) | Buffer::Nullable(_) => {
                        sub_array(xs, range, span)?
                    }
                }
            }
            (Value::Array(xs, _), "reachable") => crate::graph::reachable(xs, args, span)?,
            (Value::Array(xs, _), "zip") => {
                let Value::Array(ys, _) = &args[0] else {
                    unreachable!()
                };
                let n = xs.len().min(ys.len());
                let mut pairs = Vec::with_capacity(n);
                for i in 0..n {
                    pairs.push(Value::variant(
                        shiki_syntax::TUPLE,
                        vec![xs.item(i), ys.item(i)],
                        span,
                    )?);
                }
                Value::array(pairs, span)?
            }
            (Value::Array(xs, _), "sorted") => match xs {
                Buffer::Packed(p) => {
                    let mut data = p.data.clone();
                    match p.kind {
                        Kind::Int => data.sort_unstable_by_key(|&w| w as i64),
                        Kind::Char => data.sort_unstable(),
                        Kind::Bool => {
                            let zeros = data.iter().filter(|&&w| w == 0).count();
                            data[..zeros].fill(0);
                            data[zeros..].fill(1);
                        }
                        Kind::Float => {
                            data.sort_by(|&a, &b| cmp_f64(f64::from_bits(a), f64::from_bits(b)));
                        }
                    }
                    Value::Array(Buffer::packed(p.kind, data), 1)
                }
                _ => {
                    let mut items = xs.to_vec();
                    if items.iter().any(crate::hooks::hooked) {
                        items = sort_by(&items, |a, b| {
                            crate::hooks::compare(self, a, b, span).map(|o| o as i64)
                        })?;
                    } else {
                        items.sort_by(order);
                    }
                    Value::array(items, span)?
                }
            },
            // Stable: equal elements keep their order (ADR 0359).
            (Value::Array(xs, _), "sorted_desc") => {
                let mut items = xs.to_vec();
                if items.iter().any(crate::hooks::hooked) {
                    items = sort_by(&items, |a, b| {
                        crate::hooks::compare(self, b, a, span).map(|o| o as i64)
                    })?;
                } else {
                    items.sort_by(|a, b| order(b, a));
                }
                Value::array(items, span)?
            }
            (Value::Array(xs, _), "sort_by_key") => {
                let mut pairs = Vec::with_capacity(xs.len());
                for i in 0..xs.len() {
                    let item = xs.item(i);
                    let key = self.apply(&args[0], vec![item.clone()], span)?;
                    pairs.push((key, item));
                }
                let pairs = sort_pairs(self, pairs, span)?;
                Value::array(pairs.into_iter().map(|(_, x)| x).collect(), span)?
            }
            (Value::Array(xs, _), "binary_search" | "binary_search_by_key") => {
                // Leftmost match or insertion point under the ordered-key
                // order (ADR 0091); one key call per probe, at most
                // ceil(log2(len + 1)) probes, at the same midpoints everywhere.
                let (mut lo, mut hi, mut hit) = (0, xs.len(), false);
                while lo < hi {
                    let mid = lo + (hi - lo) / 2;
                    let item = xs.item(mid);
                    let key = match args.get(1) {
                        Some(f) => self.apply(f, vec![item], span)?,
                        None => item,
                    };
                    let o = if crate::hooks::hooked(&key) {
                        crate::hooks::compare(self, &key, &args[0], span)?
                    } else {
                        order(&key, &args[0])
                    };
                    match o {
                        Ordering::Less => lo = mid + 1,
                        found => {
                            hi = mid;
                            hit = found.is_eq();
                        }
                    }
                }
                let index = vec![Value::Lit(Literal::Int(lo as i64))];
                Value::variant(if hit { "Ok" } else { "Err" }, index, span)?
            }
            (Value::Array(xs, _), "partition") => {
                let (mut yes, mut no) = (vec![], vec![]);
                for i in 0..xs.len() {
                    let item = xs.item(i);
                    if self.apply(&args[0], vec![item.clone()], span)?.truth() {
                        yes.push(item);
                    } else {
                        no.push(item);
                    }
                }
                parts(yes, no, span)?
            }
            (Value::Array(xs, _), "group_by_key") => {
                let mut runs = vec![];
                for i in 0..xs.len() {
                    let item = xs.item(i);
                    let key = self.apply(&args[0], vec![item.clone()], span)?;
                    group(&mut runs, key, item);
                }
                groups(runs, span)?
            }
            (Value::Array(xs, _), "group_by") => {
                #[allow(clippy::mutable_key_type)] // see `unique`
                let mut all = BTreeMap::new();
                for i in 0..xs.len() {
                    let item = xs.item(i);
                    let key = self.apply(&args[0], vec![item.clone()], span)?;
                    all.entry(Key::into_key(key))
                        .or_insert_with(Vec::new)
                        .push(item);
                    self.check_comptime_len(all.len(), span)?;
                }
                group_map(all, span)?
            }
            (Value::Array(xs, _), "top_k" | "bottom_k" | "top_k_by_key" | "bottom_k_by_key") => {
                // A negative k fails like take; k = 0 calls no key function.
                let k =
                    usize::try_from(count_arg(&args[0], op, span, false)?).unwrap_or(usize::MAX);
                let mut best = Best::new(op, k, xs.len());
                let mut hooked = vec![];
                for i in 0..if k > 0 { xs.len() } else { 0 } {
                    let item = xs.item(i);
                    let key = match args.get(1) {
                        Some(f) => self.apply(f, vec![item.clone()], span)?,
                        None => item.clone(),
                    };
                    if !hooked.is_empty() || crate::hooks::hooked(&key) {
                        hooked.push((key, item));
                    } else {
                        best.offer(key, item);
                    }
                }
                if hooked.is_empty() {
                    best.finish(span)?
                } else {
                    let mut pairs = best.drain();
                    pairs.extend(hooked);
                    best_by_hooks(self, op, k, pairs, span)?
                }
            }
            (Value::Array(xs, _), "sort_by") => {
                if let Some(sorted) = self.sort_by_fast(xs, &args[0], span)? {
                    sorted
                } else {
                    let items = sort_by(xs, |a, b| {
                        self.apply(&args[0], vec![a.clone(), b.clone()], span)
                            .map(|n| n.integer())
                    })?;
                    Value::array(items, span)?
                }
            }
            (Value::Array(xs, _), "contains" | "index_of") => {
                let pos = match xs {
                    Buffer::Packed(p) => match p.kind {
                        Kind::Int => match &args[0] {
                            Value::Lit(Literal::Int(target)) => {
                                let w = *target as u64;
                                p.data.iter().position(|&x| x == w)
                            }
                            _ => None,
                        },
                        Kind::Bool => match &args[0] {
                            Value::Lit(Literal::Bool(target)) => {
                                let w = u64::from(*target);
                                p.data.iter().position(|&x| x == w)
                            }
                            _ => None,
                        },
                        Kind::Char => match &args[0] {
                            Value::Lit(Literal::Char(target)) => {
                                let w = u64::from(*target as u32);
                                p.data.iter().position(|&x| x == w)
                            }
                            _ => None,
                        },
                        Kind::Float => match args[0].float() {
                            Some(target) if !target.is_nan() => {
                                p.data.iter().position(|&x| f64::from_bits(x) == target)
                            }
                            _ => None,
                        },
                    },
                    _ => xs.iter().position(|v| v == &args[0]),
                };
                if op == "contains" {
                    Value::Lit(Literal::Bool(pos.is_some()))
                } else {
                    optional(pos.map(|i| Value::Lit(Literal::Int(i as i64))), span)?
                }
            }
            (
                Value::Array(xs, _),
                "add" | "sub" | "mul" | "div" | "scale" | "add_scaled" | "shift" | "shift2d"
                | "roll2d" | "stencil2d" | "select",
            ) => bulk(xs, op, args, span)?,
            // Vectors and matrices (ADR 0107).
            (Value::Array(..), "to_array") => base.clone(),
            (Value::Array(xs, _), "norm") => {
                let squares = dot(xs, xs, span)?;
                self.builtin_slice(squares, "sqrt", &mut [], span)?
            }
            (
                Value::Array(xs, _),
                "rows" | "cols" | "dot" | "sum" | "transpose" | "mul_vec" | "matmul",
            ) => sized(xs, op, args, span)?,
            (Value::Array(xs, _), "is_permutation_of") => {
                let Value::Array(ys, _) = &args[0] else {
                    unreachable!("checked array argument")
                };
                Value::Lit(Literal::Bool(permutation(xs, ys)))
            }
            // ADR 0143.
            (Value::Array(xs, _), "retain") => {
                let mut kept = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    if self.apply(&args[0], vec![x.clone()], span)?.truth() {
                        kept.push(x.clone());
                    }
                }
                Value::array(kept, span)?
            }
            (Value::Array(xs, _), "starts_with" | "ends_with") => {
                let Value::Array(ys, _) = &args[0] else {
                    unreachable!("checked array argument")
                };
                let found = if op == "starts_with" {
                    xs.starts_with(ys)
                } else {
                    xs.ends_with(ys)
                };
                Value::Lit(Literal::Bool(found))
            }
            (Value::Array(xs, _), "last_index_of") => {
                let pos = xs.iter().rposition(|v| v == &args[0]);
                optional(pos.map(|i| Value::Lit(Literal::Int(i as i64))), span)?
            }
            (Value::Array(xs, _), "chunks_exact") => {
                let width =
                    usize::try_from(count_arg(&args[0], op, span, true)?).unwrap_or(usize::MAX);
                let parts = xs
                    .chunks_exact(width)
                    .map(|s| Value::array(s.to_vec(), span))
                    .collect::<Result<Vec<_>, _>>()?;
                Value::array(parts, span)?
            }
            (Value::Array(xs, _), "dedup_by_key" | "unique_by_key") => {
                let mut keys = Vec::with_capacity(xs.len());
                for x in xs.iter() {
                    keys.push(self.apply(&args[0], vec![x.clone()], span)?);
                }
                let kept: Vec<Value> = if op == "dedup_by_key" {
                    (0..xs.len())
                        .filter(|&i| i == 0 || keys[i - 1] != keys[i])
                        .map(|i| xs[i].clone())
                        .collect()
                } else {
                    unique_indices(&keys)
                        .into_iter()
                        .map(|i| xs[i].clone())
                        .collect()
                };
                Value::array(kept, span)?
            }
            (Value::Array(xs, _), "dedup") => match xs {
                Buffer::Packed(p) => {
                    let mut data = p.data.clone();
                    match p.kind {
                        Kind::Int | Kind::Bool | Kind::Char => data.dedup(),
                        Kind::Float => {
                            data.dedup_by(|a, b| f64::from_bits(*a) == f64::from_bits(*b));
                        }
                    }
                    Value::Array(Buffer::packed(p.kind, data), 1)
                }
                _ => {
                    let mut items = xs.to_vec();
                    items.dedup();
                    Value::array(items, span)?
                }
            },
            (Value::Array(xs, _), "unique") => match xs {
                Buffer::Packed(p) => {
                    let mut out = Vec::with_capacity(p.data.len().min(1024));
                    match p.kind {
                        Kind::Int | Kind::Char => {
                            let mut seen = HashSet::with_capacity(p.data.len().min(4096));
                            for &w in &p.data {
                                if seen.insert(w) {
                                    out.push(w);
                                }
                            }
                        }
                        Kind::Bool => {
                            let mut seen = [false; 2];
                            for &w in &p.data {
                                let idx = usize::from(w != 0);
                                if !seen[idx] {
                                    seen[idx] = true;
                                    out.push(w);
                                }
                            }
                        }
                        Kind::Float => {
                            let mut seen = HashSet::with_capacity(p.data.len().min(4096));
                            for &w in &p.data {
                                let n = f64::from_bits(w);
                                if n.is_nan() || seen.insert(if n == 0.0 { 0 } else { w }) {
                                    out.push(w);
                                }
                            }
                        }
                    }
                    Value::Array(Buffer::packed(p.kind, out), 1)
                }
                _ => Value::array(unique(xs), span)?,
            },
            (Value::Array(xs, d), "reverse") => match xs {
                Buffer::Packed(p) => {
                    let mut data = p.data.clone();
                    data.reverse();
                    Value::Array(Buffer::packed(p.kind, data), 1)
                }
                _ => Value::Array(
                    Buffer::from(xs.iter().rev().cloned().collect::<Vec<_>>()),
                    *d,
                ),
            },
            (Value::Array(xs, _), "windows" | "chunks") => {
                let width =
                    usize::try_from(count_arg(&args[0], op, span, true)?).unwrap_or(usize::MAX);
                if op == "windows"
                    && (xs.len() + 1).saturating_sub(width).saturating_mul(width) > 1_048_576
                {
                    return Err(Diagnostic::new(
                        "SHK-R005",
                        span,
                        "window output exceeds element limit",
                    )
                    .into());
                }
                match xs {
                    Buffer::Packed(p) => {
                        let parts: Vec<Value> = if op == "windows" {
                            p.data
                                .windows(width)
                                .map(|s| Value::Array(Buffer::packed(p.kind, s.to_vec()), 1))
                                .collect()
                        } else {
                            p.data
                                .chunks(width)
                                .map(|s| Value::Array(Buffer::packed(p.kind, s.to_vec()), 1))
                                .collect()
                        };
                        let depth = if parts.is_empty() { 1 } else { 2 };
                        Value::Array(Buffer::Values(Arc::new(parts)), depth)
                    }
                    _ => {
                        let wrap = |s: &[Value]| Value::array(s.to_vec(), span);
                        let parts = if op == "windows" {
                            xs.windows(width).map(wrap).collect::<Result<Vec<_>, _>>()?
                        } else {
                            xs.chunks(width).map(wrap).collect::<Result<Vec<_>, _>>()?
                        };
                        Value::array(parts, span)?
                    }
                }
            }
            (Value::Array(xs, _), "first") => optional((!xs.is_empty()).then(|| xs.item(0)), span)?,
            (Value::Array(xs, _), "last") => {
                optional(xs.len().checked_sub(1).map(|i| xs.item(i)), span)?
            }
            (Value::Array(xs, _), "len") => Value::Lit(Literal::Int(xs.len() as i64)),
            (Value::Array(xs, _), "get") => {
                let index = usize::try_from(args[0].integer()).ok();
                optional(index.filter(|&i| i < xs.len()).map(|i| xs.item(i)), span)?
            }
            (Value::Queue(..), "push" | "push_front" | "push_back") => {
                let mut out = base;
                out.queue_push_in_place(self, op, take_arg(args, 0), span)?;
                out
            }
            (Value::Queue(queue, _), op) if op != "iter" => {
                queue.method(self, op, take_all(args), span)?
            }
            (Value::Soa(..), op) if op != "iter" => {
                let Value::Soa(soa, _) = base else {
                    unreachable!("checked Soa")
                };
                crate::soa::Soa::method(soa, op, take_all(args), span)?
            }
            (Value::Map(m, _), "min" | "max" | "min_key" | "max_key") => {
                let pair = if op.starts_with("min") {
                    m.first_key_value()
                } else {
                    m.last_key_value()
                };
                let item = match pair {
                    Some((key, _)) if op.ends_with("_key") => Some(key.value()),
                    Some((key, value)) => Some(Value::variant(
                        shiki_syntax::TUPLE,
                        vec![key.value(), value.clone()],
                        span,
                    )?),
                    None => None,
                };
                optional(item, span)?
            }
            (Value::Set(s), "min" | "max") => optional(
                if op == "min" { s.first() } else { s.last() }.map(Key::value),
                span,
            )?,
            (Value::Map(..) | Value::Set(_), "range" | "range_inclusive") => {
                use std::ops::Bound::*;
                let start = Key::into_key(take_arg(args, 0));
                let end = Key::into_key(take_arg(args, 1));
                let non_empty = if op == "range" {
                    start < end
                } else {
                    start <= end
                };
                if !non_empty {
                    Value::Iterator(
                        Source::Array(Buffer::Values(Arc::new(vec![]))).pipeline(),
                        1,
                    )
                } else {
                    let end_bound = if op == "range" {
                        Excluded(end)
                    } else {
                        Included(end)
                    };
                    match base {
                        Value::Map(m, d) => Value::Iterator(
                            Source::MapRange(m, Included(start), end_bound).pipeline(),
                            d,
                        ),
                        Value::Set(s) => Value::Iterator(
                            Source::SetRange(s, Included(start), end_bound).pipeline(),
                            1,
                        ),
                        _ => unreachable!(),
                    }
                }
            }
            (Value::Map(m, _), "len") => Value::Lit(Literal::Int(m.len() as i64)),
            (Value::Set(s), "len") => Value::Lit(Literal::Int(s.len() as i64)),
            (Value::EnumSet(s), "len") => Value::Lit(Literal::Int(s.len() as i64)),
            (Value::EnumMap(m, _), "len") => Value::Lit(Literal::Int(m.values.len() as i64)),
            (Value::EnumSet(s), "contains") => {
                let Value::Variant(tag, _, _) = &args[0] else {
                    unreachable!("checked enum key")
                };
                Value::Lit(Literal::Bool(s.contains_tag(tag)))
            }
            (Value::EnumSet(_), "insert" | "remove") => {
                let mut out = base;
                let key = take_arg(args, 0);
                out.enum_set_mutate_in_place(op, key);
                out
            }
            (
                Value::EnumSet(a),
                "union" | "intersection" | "difference" | "symmetric_difference",
            ) => {
                let Value::EnumSet(b) = &args[0] else {
                    unreachable!("checked enum set")
                };
                let out = match op {
                    "union" => a.union(b),
                    "intersection" => a.intersection(b),
                    "difference" => a.difference(b),
                    "symmetric_difference" => a.symmetric_difference(b),
                    _ => unreachable!(),
                };
                Value::EnumSet(Arc::new(out))
            }
            (Value::EnumSet(a), "is_subset" | "is_superset") => {
                let Value::EnumSet(b) = &args[0] else {
                    unreachable!("checked enum set")
                };
                let result = if op == "is_subset" {
                    a.is_subset(b)
                } else {
                    a.is_superset(b)
                };
                Value::Lit(Literal::Bool(result))
            }
            (Value::EnumSet(s), "to_array") => Value::array(s.to_values(), span)?,
            (Value::EnumMap(m, _), "get") => m.get_value(&args[0]),
            (Value::EnumMap(..), "set" | "with") => {
                let mut out = base;
                let key = take_arg(args, 0);
                let val = take_arg(args, 1);
                out.enum_map_set_in_place(key, val, span)?;
                out
            }
            (Value::EnumMap(m, d), "entries" | "iter") => {
                Value::Iterator(Source::EnumMapEntries(m.clone()).pipeline(), *d)
            }
            (Value::EnumMap(m, d), "values") => {
                Value::Iterator(Source::EnumMapValues(m.clone()).pipeline(), *d)
            }
            // Set algebra (ADR 0115), on the receiver's storage when unique.
            (Value::Set(_), "union" | "intersection" | "difference" | "symmetric_difference") => {
                let (Value::Set(mut a), Value::Set(b)) = (base, take_arg(args, 0)) else {
                    unreachable!("checked set")
                };
                #[allow(clippy::mutable_key_type)] // see `unique`
                let keys = Arc::make_mut(&mut a);
                match op {
                    "union" => keys.extend(b.iter().cloned()),
                    "intersection" => keys.retain(|k| b.contains(k)),
                    "difference" => keys.retain(|k| !b.contains(k)),
                    _ => {
                        for k in b.iter() {
                            if !keys.remove(k) {
                                keys.insert(k.clone());
                            }
                        }
                    }
                }
                Value::Set(a)
            }
            (Value::Set(a), "is_subset" | "is_superset" | "is_disjoint") => {
                let Value::Set(b) = &args[0] else {
                    unreachable!("checked set")
                };
                Value::Lit(Literal::Bool(match op {
                    "is_subset" => a.is_subset(b),
                    "is_superset" => a.is_superset(b),
                    _ => a.is_disjoint(b),
                }))
            }
            (Value::Set(a), "to_array") => Value::array(a.iter().map(Key::value).collect(), span)?,
            (Value::Map(..), "merge") => {
                let Value::Map(other, other_depth) = take_arg(args, 0) else {
                    unreachable!("checked map")
                };
                let Value::Map(mut m, depth) = base else {
                    unreachable!("checked map")
                };
                let entries = Arc::make_mut(&mut m);
                for (k, v) in other.raw_iter() {
                    entries.insert(k.clone(), v.clone());
                }
                Value::Map(m, depth.max(other_depth))
            }
            (Value::Map(m, _), "filter" | "map_values") => {
                let mut out = if op == "map_values" {
                    ValueMap::with_capacity(m.len())
                } else {
                    ValueMap::new()
                };
                for (k, v) in m.iter() {
                    if op == "filter" {
                        let keep = self.apply(&args[0], vec![k.value(), v.clone()], span)?;
                        if keep.truth() {
                            out.insert(k.clone(), v.clone());
                        }
                    } else {
                        out.insert(k.clone(), self.apply(&args[0], vec![v.clone()], span)?);
                    }
                }
                let depth = Value::depth(out.raw_values(), span)?;
                Value::Map(Arc::new(out), depth)
            }
            (Value::Map(m, _), "contains_value") => {
                Value::Lit(Literal::Bool(m.raw_values().any(|v| v == &args[0])))
            }
            (Value::Set(s), "contains") => {
                let key = Key::into_key(take_arg(args, 0));
                Value::Lit(Literal::Bool(s.contains(&key)))
            }
            (Value::Set(_), "insert" | "remove") => {
                let mut out = base;
                let key = take_arg(args, 0);
                out.set_mutate_in_place(op, key);
                out
            }
            (Value::Map(m, d), "entries" | "iter") => {
                Value::Iterator(Source::Entries(m.clone()).pipeline(), *d)
            }
            (Value::Map(m, d), "values") => {
                Value::Iterator(Source::Values(m.clone()).pipeline(), *d)
            }
            (
                Value::Array(..)
                | Value::Set(_)
                | Value::EnumSet(_)
                | Value::Queue(..)
                | Value::Soa(..),
                "iter",
            )
            | (Value::Map(..) | Value::EnumMap(..), "keys") => {
                let (p, d) = base.pipeline();
                Value::Iterator(p, d)
            }
            (Value::Iterator(p, _), "to_sorted_set") => {
                #[allow(clippy::mutable_key_type)] // see `unique`
                let mut set = BTreeSet::new();
                self.traverse(p, span, |vm, v| {
                    set.insert(Key::into_key(v));
                    vm.check_comptime_len(set.len(), span)?;
                    Ok(false)
                })?;
                Value::Set(Arc::new(set))
            }
            // Occurrences of each item, in key order (ADR 0143).
            (Value::Iterator(p, _), "counts") => {
                let mut map = ValueMap::new();
                self.traverse(p, span, |vm, v| {
                    map.increment_int(Key::into_key(v));
                    vm.check_comptime_len(map.len(), span)?;
                    Ok(false)
                })?;
                Value::Map(Arc::new(map), 1)
            }
            (Value::Iterator(p, _), "to_map" | "to_sorted_map") => {
                let mut map = ValueMap::new();
                let mut depth = 1usize;
                let mut overwritten = false;
                self.traverse(p, span, |vm, v| {
                    let Value::Variant(_, fields, _) = v else {
                        unreachable!()
                    };
                    let val = fields[1].clone();
                    depth = depth.max(Value::depth(std::iter::once(&val), span)?);
                    if map.insert(Key::from_value(&fields[0]), val).is_some() {
                        overwritten = true;
                    }
                    vm.check_comptime_len(map.len(), span)?;
                    Ok(false)
                })?;
                if overwritten && depth > 1 {
                    depth = Value::depth(map.raw_values(), span)?;
                }
                Value::Map(Arc::new(map), depth)
            }
            (
                Value::Iterator(p, _),
                "to_deque" | "to_min_heap" | "to_max_heap" | "to_min_heap_by_key"
                | "to_max_heap_by_key",
            ) => {
                let mut queue = crate::queue::Queue::empty(op, args, span)?;
                self.traverse(p, span, |vm, v| {
                    queue.push_in_place(vm, v, false, span)?;
                    vm.check_comptime_len(queue.len(), span)?;
                    Ok(false)
                })?;
                queue.value()
            }
            (Value::Iterator(p, d), "collect") => {
                if p.stages.is_empty() {
                    if let Source::Chars(s) = &p.source {
                        self.check_comptime_len(s.len(), span)?;
                        let data: Vec<u64> = s.chars().map(|c| u64::from(c as u32)).collect();
                        return Ok(Value::Array(Buffer::packed(Kind::Char, data), 1));
                    }
                    if let Source::Array(xs) = &p.source {
                        self.check_comptime_len(xs.len(), span)?;
                        return Ok(Value::Array(xs.clone(), *d));
                    }
                }
                let cap_max = if self.comptime_budget() {
                    4_096
                } else {
                    65_536
                };
                let hint = crate::cursor::upper_bound(p)
                    .map(|n| n.min(cap_max) as usize)
                    .unwrap_or(0);
                let mut buf = Buffer::Values(Arc::new(Vec::new()));
                let mut depth = 1usize;
                self.traverse(p, span, |vm, v| {
                    depth = depth.max(Value::depth(std::iter::once(&v), span)?);
                    buf.push_with_capacity(v, hint);
                    vm.check_comptime_len(buf.len(), span)?;
                    Ok(false)
                })?;
                Value::Array(buf, depth)
            }
            (Value::Iterator(p, _), "sum" | "product") => {
                let mut acc = take_arg(args, 0);
                let operator = if op == "sum" { "+" } else { "*" };
                self.traverse(p, span, |_, value| {
                    let prev = std::mem::replace(&mut acc, UNIT);
                    acc = prev.binary(operator, value, span)?;
                    Ok(false)
                })?;
                acc
            }
            (Value::Iterator(p, _), "min" | "max" | "min_by_key" | "max_by_key") => {
                let mut best = None::<(Value, Value)>;
                let wanted = if op.starts_with("min") {
                    Ordering::Less
                } else {
                    Ordering::Greater
                };
                self.traverse(p, span, |vm, v| {
                    let key = match args.first() {
                        Some(f) => vm.apply(f, vec![v.clone()], span)?,
                        None => v.clone(),
                    };
                    let better = match &best {
                        None => true,
                        Some((prior, _)) if crate::hooks::hooked(&key) => {
                            crate::hooks::compare(vm, &key, prior, span)? == wanted
                        }
                        Some((prior, _)) => order(&key, prior) == wanted,
                    };
                    if better {
                        best = Some((key, v));
                    }
                    Ok(false)
                })?;
                optional(best.map(|(_, v)| v), span)?
            }
            (Value::Iterator(p, _), "partition") => {
                let (mut yes, mut no) = (vec![], vec![]);
                self.traverse(p, span, |vm, v| {
                    if vm.apply(&args[0], vec![v.clone()], span)?.truth() {
                        yes.push(v);
                    } else {
                        no.push(v);
                    }
                    Ok(false)
                })?;
                parts(yes, no, span)?
            }
            (Value::Iterator(p, _), "group_by_key") => {
                let mut runs = vec![];
                self.traverse(p, span, |vm, v| {
                    let key = vm.apply(&args[0], vec![v.clone()], span)?;
                    group(&mut runs, key, v);
                    Ok(false)
                })?;
                groups(runs, span)?
            }
            (Value::Iterator(p, _), "group_by") => {
                #[allow(clippy::mutable_key_type)] // see `unique`
                let mut all = BTreeMap::new();
                self.traverse(p, span, |vm, v| {
                    let key = vm.apply(&args[0], vec![v.clone()], span)?;
                    all.entry(Key::into_key(key))
                        .or_insert_with(Vec::new)
                        .push(v);
                    vm.check_comptime_len(all.len(), span)?;
                    Ok(false)
                })?;
                group_map(all, span)?
            }
            (Value::Iterator(p, _), "top_k" | "bottom_k" | "top_k_by_key" | "bottom_k_by_key") => {
                // A single pass keeping k elements; k = 0 reads no input.
                let k =
                    usize::try_from(count_arg(&args[0], op, span, false)?).unwrap_or(usize::MAX);
                let mut best = Best::new(op, k, 1024);
                let mut hooked = vec![];
                if k > 0 {
                    self.traverse(p, span, |vm, v| {
                        let key = match args.get(1) {
                            Some(f) => vm.apply(f, vec![v.clone()], span)?,
                            None => v.clone(),
                        };
                        if !hooked.is_empty() || crate::hooks::hooked(&key) {
                            hooked.push((key, v));
                        } else {
                            best.offer(key, v);
                        }
                        Ok(false)
                    })?;
                }
                if hooked.is_empty() {
                    best.finish(span)?
                } else {
                    let mut pairs = best.drain();
                    pairs.extend(hooked);
                    best_by_hooks(self, op, k, pairs, span)?
                }
            }
            (Value::Iterator(p, depth), "next") => {
                let mut head = None;
                self.traverse(p, span, |_, v| {
                    head = Some(v);
                    Ok(true)
                })?;
                // A snapshot is a recipe. Coalesce successive advances so that
                // the recipe's depth stays bounded even on infinite inputs.
                let mut tail = (**p).clone();
                let suffix = if tail.stages.is_empty() && head.is_some() {
                    match &p.source {
                        Source::Array(xs) => {
                            let mut window = crate::views::Window::whole(xs.clone());
                            window.lo += 1;
                            Some(Source::Window(window))
                        }
                        Source::Window(w) => Some(Source::Window(w.sub(1, w.len()))),
                        source => source.jump("skip", 1),
                    }
                } else {
                    None
                };
                if let Some(source) = suffix {
                    tail.source = source;
                } else if head.is_some() {
                    match tail.stages.last_mut() {
                        Some(Stage::Skip(n)) if *n < u64::MAX => *n += 1,
                        _ => tail.stages.push(Stage::Skip(1)),
                    }
                }
                Value::tagged_array(
                    TUPLE_TAG,
                    [
                        optional(head, span)?,
                        Value::Iterator(Arc::new(tail), *depth),
                    ],
                    span,
                )?
            }
            (Value::Iterator(p, _), "nth")
                if p.stages.is_empty()
                    && let Some(rest) =
                        p.source.jump("skip", count_arg(&args[0], op, span, false)?) =>
            {
                let mut found = None;
                self.traverse(&rest.pipeline(), span, |_, v| {
                    found = Some(v);
                    Ok(true)
                })?;
                optional(found, span)?
            }
            (Value::Iterator(p, _), "nth") => {
                let mut index = count_arg(&args[0], op, span, false)?;
                let mut found = None;
                self.traverse(p, span, |_, v| {
                    if index == 0 {
                        found = Some(v);
                        return Ok(true);
                    }
                    index -= 1;
                    Ok(false)
                })?;
                optional(found, span)?
            }
            (Value::Iterator(p, _), "first" | "last" | "reduce") => {
                let mut result = None;
                self.traverse(p, span, |vm, v| {
                    result = Some(match result.take() {
                        Some(acc) if op == "reduce" => vm.apply(&args[0], vec![acc, v], span)?,
                        _ => v,
                    });
                    Ok(op == "first")
                })?;
                optional(result, span)?
            }
            (Value::Iterator(p, _), "any" | "all") => {
                let mut answer = op == "all";
                self.traverse(p, span, |vm, v| {
                    answer = vm.apply(&args[0], vec![v], span)?.truth();
                    Ok(answer == (op == "any"))
                })?;
                Value::Lit(Literal::Bool(answer))
            }
            (Value::Iterator(p, _), "find_map") => {
                let mut result = optional(None, span)?;
                self.traverse(p, span, |vm, v| {
                    result = vm.apply(&args[0], vec![v], span)?;
                    Ok(matches!(&result, Value::Variant(tag, ..) if tag == "Some"))
                })?;
                result
            }
            (Value::Iterator(p, _), "find" | "position" | "count") => {
                if op == "count"
                    && let Some(n) = crate::cursor::exact_len(p)
                {
                    let count = i64::try_from(n).map_err(|_| {
                        Diagnostic::new("SHK-R001", span, "iterator count overflow")
                    })?;
                    return Ok(Value::Lit(Literal::Int(count)));
                }
                let mut index = 0_i64;
                let mut found = None;
                self.traverse(p, span, |vm, v| {
                    if op != "count" && vm.apply(&args[0], vec![v.clone()], span)?.truth() {
                        found = Some(if op == "find" {
                            v
                        } else {
                            Value::Lit(Literal::Int(index))
                        });
                        return Ok(true);
                    }
                    if op != "find" {
                        index = index.checked_add(1).ok_or_else(|| {
                            Diagnostic::new("SHK-R001", span, "iterator count overflow")
                        })?;
                    }
                    Ok(false)
                })?;
                if op == "count" {
                    Value::Lit(Literal::Int(index))
                } else {
                    optional(found, span)?
                }
            }
            // `collect()` into `Result[Array[T], E]` or `Option[Array[T]]`
            // (#215) and `try_collect()` (#446): stops at the first `Err` or
            // `None`.
            (Value::Iterator(p, _), "@sequence") => {
                let tag = take_arg(args, 0);
                let mut payloads = vec![];
                let mut failed = None;
                self.traverse(p, span, |vm, v| match &v {
                    Value::Variant(t, fields, _) if t == "Ok" || t == "Some" => {
                        payloads.push(fields[0].clone());
                        vm.check_comptime_len(payloads.len(), span)?;
                        Ok(false)
                    }
                    _ => {
                        failed = Some(v);
                        Ok(true)
                    }
                })?;
                match failed {
                    Some(failure) => failure,
                    None => {
                        let Value::Lit(Literal::String(tag)) = &tag else {
                            unreachable!("checked @sequence")
                        };
                        Value::variant(tag, vec![Value::array(payloads, span)?], span)?
                    }
                }
            }
            (Value::Iterator(p, _), "rfind") => {
                let rev = Source::Reverse(p.clone()).pipeline();
                let mut found = None;
                self.traverse(&rev, span, |vm, v| {
                    if vm.apply(&args[0], vec![v.clone()], span)?.truth() {
                        found = Some(v);
                        return Ok(true);
                    }
                    Ok(false)
                })?;
                optional(found, span)?
            }
            (Value::Iterator(p, _), "rposition") => {
                let mut found = None;
                if let Some(total) = crate::cursor::exact_len(p)
                    && crate::cursor::is_direct_reverse(p)
                {
                    let rev = Source::Reverse(p.clone()).pipeline();
                    let mut from_back = 0_u128;
                    self.traverse(&rev, span, |vm, v| {
                        if vm.apply(&args[0], vec![v], span)?.truth() {
                            let front = total - 1 - from_back;
                            let idx = i64::try_from(front).map_err(|_| {
                                Diagnostic::new("SHK-R001", span, "iterator count overflow")
                            })?;
                            found = Some(Value::Lit(Literal::Int(idx)));
                            return Ok(true);
                        }
                        from_back += 1;
                        Ok(false)
                    })?;
                } else {
                    let mut items = vec![];
                    self.traverse(p, span, |vm, v| {
                        items.push(v);
                        vm.check_comptime_len(items.len(), span)?;
                        Ok(false)
                    })?;
                    for (i, v) in items.into_iter().enumerate().rev() {
                        if (i & 255) == 0 || self.comptime_budget() {
                            self.check_cancelled(span)?;
                        }
                        if self.apply(&args[0], vec![v], span)?.truth() {
                            let idx = i64::try_from(i).map_err(|_| {
                                Diagnostic::new("SHK-R001", span, "iterator count overflow")
                            })?;
                            found = Some(Value::Lit(Literal::Int(idx)));
                            break;
                        }
                    }
                }
                optional(found, span)?
            }
            (Value::Iterator(p, _), "try_for_each") => {
                let f = take_arg(args, 0);
                let mut error = None;
                self.traverse(p, span, |vm, v| {
                    let result = vm.apply(&f, vec![v], span)?;
                    let Value::Variant(tag, ..) = &result else {
                        unreachable!("checked Result")
                    };
                    if tag == "Err" {
                        error = Some(result);
                        return Ok(true);
                    }
                    Ok(false)
                })?;
                match error {
                    Some(err) => err,
                    None => Value::variant("Ok", vec![UNIT], span)?,
                }
            }
            (Value::Iterator(p, _), "try_fold") => {
                let mut acc = take_arg(args, 0);
                let f = take_arg(args, 1);
                let mut error = None;
                self.traverse(p, span, |vm, v| {
                    let input = std::mem::replace(&mut acc, UNIT);
                    let result = vm.apply(&f, vec![input, v], span)?;
                    let Value::Variant(tag, fields, _) = &result else {
                        unreachable!("checked Result")
                    };
                    if tag == "Err" {
                        error = Some(result);
                        return Ok(true);
                    }
                    acc = fields[0].clone();
                    Ok(false)
                })?;
                match error {
                    Some(err) => err,
                    None => Value::variant("Ok", vec![acc], span)?,
                }
            }
            (Value::Iterator(p, _), "fold") => {
                let mut acc = take_arg(args, 0);
                let f = take_arg(args, 1);
                self.traverse(p, span, |vm, v| {
                    acc = vm.apply(&f, vec![std::mem::replace(&mut acc, UNIT), v], span)?;
                    Ok(false)
                })?;
                acc
            }
            (Value::Iterator(p, _), "for_each") => {
                self.traverse(p, span, |vm, v| {
                    vm.apply(&args[0], vec![v], span)?;
                    Ok(false)
                })?;
                UNIT
            }
            (Value::Iterator(p, _), "min_by" | "max_by") => {
                // Ties keep the earlier element, as min_by_key and max_by_key do.
                let mut best = None::<Value>;
                let wanted = if op == "min_by" { -1 } else { 1 };
                self.traverse(p, span, |vm, v| {
                    let better = match &best {
                        None => true,
                        Some(prior) => {
                            let c = vm.apply(&args[0], vec![v.clone(), prior.clone()], span)?;
                            c.integer().signum() == wanted
                        }
                    };
                    if better {
                        best = Some(v);
                    }
                    Ok(false)
                })?;
                optional(best, span)?
            }
            (Value::Iterator(p, _), "unzip") => {
                let (mut left, mut right) = (vec![], vec![]);
                self.traverse(p, span, |vm, v| {
                    let Value::Variant(_, pair, _) = v else {
                        unreachable!("checked pair")
                    };
                    left.push(pair[0].clone());
                    right.push(pair[1].clone());
                    vm.check_comptime_len(left.len(), span)?;
                    Ok(false)
                })?;
                let parts = vec![Value::array(left, span)?, Value::array(right, span)?];
                Value::variant(shiki_syntax::TUPLE, parts, span)?
            }
            (Value::Iterator(p, _), "collect_string") => {
                let mut out = String::new();
                self.traverse(p, span, |vm, v| {
                    match v {
                        Value::Lit(Literal::Char(c)) => out.push(c),
                        Value::Lit(Literal::String(s)) => out.push_str(&s),
                        _ => unreachable!("checked text item"),
                    }
                    vm.check_comptime_len(out.len(), span)?;
                    Ok(false)
                })?;
                Value::Lit(Literal::String(out.into()))
            }
            (
                Value::Iterator(p, _),
                "zip" | "chain" | "flat_map" | "rev" | "flatten" | "cycle" | "intersperse",
            ) => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let source = match op {
                    "zip" => Source::Zip(p.clone(), args[0].pipeline().0),
                    "chain" => Source::Chain(p.clone(), args[0].pipeline().0),
                    "flat_map" => Source::FlatMap(p.clone(), take_arg(args, 0)),
                    "flatten" => Source::Flatten(p.clone()),
                    "intersperse" => Source::Intersperse(p.clone(), take_arg(args, 0)),
                    "cycle" => Source::Cycle(p.clone()),
                    _ => Source::Reverse(p.clone()),
                };
                Value::Iterator(source.pipeline(), depth)
            }
            (Value::Iterator(p, _), "skip" | "step_by")
                if p.stages.is_empty()
                    && let Some(source) = p
                        .source
                        .jump(op, count_arg(&args[0], op, span, op == "step_by")?) =>
            {
                Value::Iterator(source.pipeline(), 1)
            }
            (Value::Iterator(p, _), _) => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let stage = match op {
                    "enumerate" => Stage::Enumerate(0),
                    "scan" => Stage::Scan(take_arg(args, 0), take_arg(args, 1)),
                    "map" => Stage::Map(take_arg(args, 0)),
                    "filter" => Stage::Filter(take_arg(args, 0)),
                    "filter_map" => Stage::FilterMap(take_arg(args, 0)),
                    "skip_while" => {
                        Stage::SkipWhile(args.first_mut().map(|v| std::mem::replace(v, UNIT)))
                    }
                    "take_while" => Stage::TakeWhile(take_arg(args, 0)),
                    "map_while" => Stage::MapWhile(take_arg(args, 0)),
                    "step_by" => Stage::StepBy {
                        step: count_arg(&args[0], op, span, true)?,
                        remaining: 0,
                    },
                    "take" | "skip" => {
                        let n = count_arg(&args[0], op, span, false)?;
                        if op == "take" {
                            Stage::Take(n)
                        } else {
                            Stage::Skip(n)
                        }
                    }
                    _ => unreachable!("checked method"),
                };
                let mut next = (**p).clone();
                next.stages.push(stage);
                Value::Iterator(Arc::new(next), depth)
            }
            _ => unreachable!("checked receiver"),
        })
    }
}
