//! Common operations for the reference evaluator and ahead-of-time runtime.
use crate::value::{Key, Pipeline, Source, Stage, Value};
use shiki_syntax::{Diagnostic, Dtype, Literal, Span, Width};
use std::{cmp::Ordering, collections::BTreeSet, sync::Arc};

const UNIT: Value = Value::Lit(Literal::Unit);
pub(super) fn optional(value: Option<Value>, span: Span) -> Result<Value, Diagnostic> {
    match value {
        Some(v) => Value::variant("Some", vec![v], span),
        None => Value::variant("None", vec![], span),
    }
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

// Floating-point NaN signs and payloads are not portable across targets.
// Group all NaNs last; total_cmp retains -0 before +0 for finite values.
pub(super) fn order(a: &Value, b: &Value) -> Ordering {
    let floats = |x: f64, y: f64| {
        if x.is_nan() || y.is_nan() {
            x.is_nan().cmp(&y.is_nan())
        } else {
            x.total_cmp(&y)
        }
    };
    match (a, b) {
        (Value::Lit(Literal::Narrow(_, x)), Value::Lit(Literal::Narrow(_, y))) => floats(*x, *y),
        (Value::Lit(Literal::String(x)), Value::Lit(Literal::String(y))) => x.cmp(y),
        (x, y) if x.float().is_some() => floats(x.float().unwrap(), y.float().unwrap()),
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
    let mut order: Vec<usize> = (0..xs.len()).collect();
    let mut scratch = Vec::with_capacity(xs.len());
    let mut width = 1;
    while width < xs.len() {
        for run in order.chunks(width * 2) {
            let (mut left, mut right) = run.split_at(width.min(run.len()));
            while let (Some(&a), Some(&b)) = (left.first(), right.first()) {
                if compare(&xs[a], &xs[b])? <= 0 {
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
    Ok(order.into_iter().map(|i| xs[i].clone()).collect())
}

fn count_arg(arg: &Value, op: &str, span: Span, positive: bool) -> Result<u64, Diagnostic> {
    u64::try_from(arg.integer())
        .ok()
        .filter(|n| !positive || *n > 0)
        .ok_or_else(|| Diagnostic::new("SHK-R007", span, format!("invalid {op} count")))
}

fn unique(xs: &[Value]) -> Vec<Value> {
    let mut keys = BTreeSet::new();
    let mut floats = BTreeSet::new();
    let mut result = vec![];
    for value in xs {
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
            _ => !result.contains(value),
        };
        if new {
            result.push(value.clone());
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
                machine.apply(handler, vec![Value::Lit(Literal::String(text))], span)
            }
        }
    }

    pub(crate) fn finish(self, value: Value, span: Span) -> Result<Value, Diagnostic> {
        match self {
            Self::Capture(text) => Value::variant(
                shiki_syntax::TUPLE,
                vec![value, Value::Lit(Literal::String(text))],
                span,
            ),
            Self::Handle(_) => Ok(value),
        }
    }
}

pub(crate) trait Operations: Sized {
    type Error: From<Diagnostic>;
    fn check_cancelled(&self, span: Span) -> Result<(), Self::Error>;
    fn apply(&mut self, fun: &Value, args: Vec<Value>, span: Span) -> Result<Value, Self::Error>;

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
        'items: while !stages.iter().any(|s| matches!(s, Stage::Take(0))) {
            let Some(mut v) = pull(self)? else { break };
            for stage in stages.iter_mut() {
                match stage {
                    Stage::Map(f) => v = self.apply(f, vec![v], span)?,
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
        Ok(match (&base, op) {
            (Value::Record(_, fields, _), _) => self.apply(&fields[op], args, span)?,
            (_, "grad" | "value_and_grad" | "hvp" | "second_derivative") => {
                crate::autodiff::differentiate(self, &base, &args, op, span)?
            }
            (Value::Data(v), _) => v.method(op, &args, span)?,
            (Value::Tracked(x, _), "to_fixed" | "to_string") => {
                crate::autodiff::unsupported();
                self.builtin(Value::Lit(Literal::Float(*x)), op, args, span)?
            }
            (Value::Lit(_), "to_string") => Value::Lit(Literal::String(base.to_string())),
            (Value::Lit(Literal::Int(x)), "to_f64_round") => {
                let mode = shiki_syntax::Rounding::parse(text_arg(&args), span)?;
                Value::Lit(Literal::Float(mode.to_f64(*x)))
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), "to_int_round") => {
                if matches!(base, Value::Tracked(..)) {
                    crate::autodiff::unsupported();
                }
                let mode = shiki_syntax::Rounding::parse(text_arg(&args), span)?;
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
            (Value::Lit(Literal::Fixed(x)), op) => {
                let Value::Lit(Literal::Fixed(y)) = &args[0] else {
                    unreachable!()
                };
                let value = x
                    .binary(op, **y)
                    .map(|n| Value::Lit(Literal::Fixed(Box::new(n))));
                if op.starts_with("checked_") {
                    optional(value, span)?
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
                    vec![Value::Lit(Literal::String(label)), values],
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
                    Value::Lit(Literal::String(format!("{x:.width$}", width = n as usize)))
                });
                optional(text, span)?
            }
            (Value::Lit(Literal::Int(_) | Literal::Float(_)) | Value::Tracked(..), "format") => {
                crate::basics::numeric_format(&base, text_arg(&args), span)?
            }
            (Value::Lit(Literal::Float(x)) | Value::Tracked(x, _), op) => {
                crate::basics::number(&base, *x, op, &args, span)?
            }
            (Value::Lit(Literal::Int(x)), "abs" | "min" | "max" | "pow") => {
                crate::basics::integer(*x, op, &args, span)?
            }
            (Value::Lit(Literal::Int(x)), op) => {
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
                optional(result.map(|v| Value::Lit(Literal::Int(v))), span)?
            }
            (Value::Lit(Literal::String(s)), op) => match op {
                "len" => Value::Lit(Literal::Int(s.chars().count() as i64)),
                "byte_len" => Value::Lit(Literal::Int(s.len() as i64)),
                "is_empty" => Value::Lit(Literal::Bool(s.is_empty())),
                "get" => {
                    let ch = usize::try_from(args[0].integer())
                        .ok()
                        .and_then(|i| s.chars().nth(i));
                    optional(ch.map(|v| Value::Lit(Literal::Char(v))), span)?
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
                        "parent" if relative_path(s) => {
                            s.rsplit_once('/').map(|(parent, _)| parent.into())
                        }
                        "join_path" if relative_path(s) && relative_path(text_arg(&args)) => {
                            Some(format!("{s}/{}", text_arg(&args)))
                        }
                        _ => None,
                    };
                    optional(result.map(|s| Value::Lit(Literal::String(s))), span)?
                }
                "to_int" => optional(
                    s.parse::<i64>().ok().map(|v| Value::Lit(Literal::Int(v))),
                    span,
                )?,
                "contains" => Value::Lit(Literal::Bool(s.contains(text_arg(&args)))),
                "starts_with" => Value::Lit(Literal::Bool(s.starts_with(text_arg(&args)))),
                "ends_with" => Value::Lit(Literal::Bool(s.ends_with(text_arg(&args)))),
                "trim" => Value::Lit(Literal::String(s.trim().into())),
                "split" => Value::array(
                    s.split(text_arg(&args))
                        .map(|v| Value::Lit(Literal::String(v.into())))
                        .collect(),
                    span,
                )?,
                "chars" => Value::Iterator(Source::Chars(Arc::from(s.as_str())).pipeline(), 1),
                _ => crate::basics::string(s, op, &args, span)?,
            },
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
                    "or_else" if success => base,
                    "unwrap" | "expect" | "unwrap_or_else" if success => fields[0].clone(),
                    "or_else" | "unwrap_or_else" => self.apply(&args[0], fields.to_vec(), span)?,
                    "unwrap" | "expect" => {
                        let message = if op == "expect" {
                            text_arg(&args).to_owned()
                        } else {
                            format!("called unwrap on {tag}")
                        };
                        return Err(Diagnostic::new("SHK-R003", span, message).into());
                    }
                    "ok_or" if success => Value::variant("Ok", vec![fields[0].clone()], span)?,
                    "ok_or" => Value::variant("Err", args, span)?,
                    "map_err" if success => base,
                    "map_err" => {
                        let err = self.apply(&args[0], vec![fields[0].clone()], span)?;
                        Value::variant("Err", vec![err], span)?
                    }
                    "is_some" | "is_ok" => Value::Lit(Literal::Bool(success)),
                    "is_none" | "is_err" => Value::Lit(Literal::Bool(!success)),
                    "unwrap_or" if success => fields[0].clone(),
                    "unwrap_or" => args.pop().unwrap(),
                    _ => unreachable!("checked variant method"),
                }
            }
            (Value::Array(xs, _), "is_empty") => Value::Lit(Literal::Bool(xs.is_empty())),
            (Value::Map(m, _), "is_empty") => Value::Lit(Literal::Bool(m.is_empty())),
            (Value::Set(s), "is_empty") => Value::Lit(Literal::Bool(s.is_empty())),
            (Value::Array(xs, _), "join") => {
                let mut out = String::new();
                for (i, x) in xs.iter().enumerate() {
                    if i > 0 {
                        out.push_str(text_arg(&args));
                    }
                    if let Value::Lit(Literal::String(s)) = x {
                        out.push_str(s);
                    }
                }
                Value::Lit(Literal::String(out))
            }
            (Value::Array(xs, d), "push") => {
                // Copy the storage once (it is shared with the receiver) and
                // append, without re-deriving the depth or the element kind.
                let item = args.pop().unwrap();
                let depth = (*d).max(Value::depth(std::iter::once(&item), span)?);
                let mut ys = xs.clone();
                ys.push(item);
                Value::Array(ys, depth)
            }
            (Value::Array(xs, _), "slice") => {
                let index = |n: usize| usize::try_from(args[n].integer()).ok();
                let slice = index(0)
                    .zip(index(1))
                    .and_then(|(start, end)| xs.get(start..end));
                optional(
                    slice.map(|s| Value::array(s.to_vec(), span)).transpose()?,
                    span,
                )?
            }
            (Value::Array(xs, _), "reachable") => crate::graph::reachable(xs, &args, span)?,
            (Value::Array(xs, _), "zip") => {
                let Value::Array(ys, _) = &args[0] else {
                    unreachable!()
                };
                let pairs = xs
                    .iter()
                    .zip(ys.iter())
                    .map(|(x, y)| {
                        Value::variant(shiki_syntax::TUPLE, vec![x.clone(), y.clone()], span)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Value::array(pairs, span)?
            }
            (Value::Array(xs, _), "sorted") => {
                let mut items = xs.to_vec();
                items.sort_by(order);
                Value::array(items, span)?
            }
            (Value::Array(xs, _), "sort_by_key") => {
                let mut pairs = Vec::with_capacity(xs.len());
                for item in xs.iter() {
                    let key = self.apply(&args[0], vec![item.clone()], span)?;
                    pairs.push((key, item));
                }
                pairs.sort_by(|(a, _), (b, _)| order(a, b));
                Value::array(pairs.into_iter().map(|(_, x)| x.clone()).collect(), span)?
            }
            (Value::Array(xs, _), "sort_by") => {
                let items = sort_by(xs, |a, b| {
                    self.apply(&args[0], vec![a.clone(), b.clone()], span)
                        .map(|n| n.integer())
                })?;
                Value::array(items, span)?
            }
            (Value::Array(xs, _), "contains") => Value::Lit(Literal::Bool(xs.contains(&args[0]))),
            (Value::Array(xs, _), "index_of") => optional(
                xs.iter()
                    .position(|v| v == &args[0])
                    .map(|i| Value::Lit(Literal::Int(i as i64))),
                span,
            )?,
            (Value::Array(xs, _), "dedup") => {
                let mut items = xs.to_vec();
                items.dedup();
                Value::array(items, span)?
            }
            (Value::Array(xs, _), "unique") => Value::array(unique(xs), span)?,
            (Value::Array(xs, _), "reverse") => {
                Value::array(xs.iter().rev().cloned().collect(), span)?
            }
            (Value::Array(xs, d), "concat" | "extend") => {
                let Value::Array(ys, e) = &args[0] else {
                    unreachable!()
                };
                let mut out = xs.clone();
                out.extend(ys);
                Value::Array(out, (*d).max(*e))
            }
            (Value::Array(xs, _), "windows" | "chunks") => {
                let width =
                    usize::try_from(count_arg(&args[0], op, span, true)?).unwrap_or(usize::MAX);
                let wrap = |s: &[Value]| Value::array(s.to_vec(), span);
                let parts = if op == "windows" {
                    if (xs.len() + 1).saturating_sub(width).saturating_mul(width) > 1_048_576 {
                        return Err(Diagnostic::new(
                            "SHK-R005",
                            span,
                            "window output exceeds element limit",
                        )
                        .into());
                    }
                    xs.windows(width).map(wrap).collect::<Result<Vec<_>, _>>()?
                } else {
                    xs.chunks(width).map(wrap).collect::<Result<Vec<_>, _>>()?
                };
                Value::array(parts, span)?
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
            (Value::Queue(queue, _), op) if op != "iter" => queue.method(self, op, args, span)?,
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
                let start = Key::from_value(&args[0]);
                let end = Key::from_value(&args[1]);
                let mut items = vec![];
                if start <= end {
                    let bounds = (
                        Included(start),
                        if op == "range" {
                            Excluded(end)
                        } else {
                            Included(end)
                        },
                    );
                    match &base {
                        Value::Map(m, _) => {
                            for (key, value) in m.range(bounds) {
                                items.push(Value::variant(
                                    shiki_syntax::TUPLE,
                                    vec![key.value(), value.clone()],
                                    span,
                                )?);
                            }
                        }
                        Value::Set(s) => items.extend(s.range(bounds).map(Key::value)),
                        _ => unreachable!(),
                    }
                }
                let depth = Value::depth(items.iter(), span)?;
                Value::Iterator(Source::Array(items.into()).pipeline(), depth)
            }
            (Value::Map(m, _), "len") => Value::Lit(Literal::Int(m.len() as i64)),
            (Value::Set(s), "len") => Value::Lit(Literal::Int(s.len() as i64)),
            (Value::Map(m, _), "contains_key") => {
                Value::Lit(Literal::Bool(m.contains_key(&Key::from_value(&args[0]))))
            }
            (Value::Map(m, _), "get") => match m.get(&Key::from_value(&args[0])) {
                Some(v) => Value::variant("Some", vec![v.clone()], span)?,
                None => Value::variant("None", vec![], span)?,
            },
            (Value::Map(..), "insert" | "remove") => {
                let Value::Map(mut map, _) = base else {
                    unreachable!()
                };
                let key = Key::from_value(&args[0]);
                if op == "insert" {
                    Arc::make_mut(&mut map).insert(key, args.pop().unwrap());
                } else {
                    Arc::make_mut(&mut map).remove(&key);
                }
                let depth = Value::depth(map.values(), span)?;
                Value::Map(map, depth)
            }
            (Value::Set(s), "contains") => {
                Value::Lit(Literal::Bool(s.contains(&Key::from_value(&args[0]))))
            }
            (Value::Set(_), "insert" | "remove") => {
                let Value::Set(mut set) = base else {
                    unreachable!()
                };
                let key = Key::from_value(&args[0]);
                if op == "insert" {
                    Arc::make_mut(&mut set).insert(key);
                } else {
                    Arc::make_mut(&mut set).remove(&key);
                }
                Value::Set(set)
            }
            (Value::Map(m, d), "entries" | "iter") => {
                let keys = Source::Keys(m.clone()).pipeline();
                let vals = Source::Values(m.clone()).pipeline();
                Value::Iterator(Source::Zip(keys, vals).pipeline(), *d)
            }
            (Value::Map(m, d), "values") => {
                Value::Iterator(Source::Values(m.clone()).pipeline(), *d)
            }
            (Value::Array(..) | Value::Set(_) | Value::Queue(..), "iter")
            | (Value::Map(..), "keys") => {
                let (p, d) = base.pipeline();
                Value::Iterator(p, d)
            }
            (Value::Iterator(p, _), "to_sorted_set") => {
                let mut set = BTreeSet::new();
                self.traverse(p, span, |_, v| {
                    set.insert(Key::from_value(&v));
                    Ok(false)
                })?;
                Value::Set(Arc::new(set))
            }
            (Value::Iterator(p, _), "to_sorted_map") => {
                let mut map = std::collections::BTreeMap::new();
                self.traverse(p, span, |_, v| {
                    let Value::Variant(_, fields, _) = v else {
                        unreachable!()
                    };
                    map.insert(Key::from_value(&fields[0]), fields[1].clone());
                    Ok(false)
                })?;
                let depth = Value::depth(map.values(), span)?;
                Value::Map(Arc::new(map), depth)
            }
            (
                Value::Iterator(p, _),
                "to_deque" | "to_min_heap" | "to_max_heap" | "to_min_heap_by_key"
                | "to_max_heap_by_key",
            ) => {
                let mut queue = crate::queue::Queue::empty(op, &args, span)?;
                self.traverse(p, span, |vm, v| {
                    queue = queue.push(vm, v, false, span)?;
                    Ok(false)
                })?;
                queue.value()
            }
            (Value::Iterator(p, _), "collect") => {
                let mut output = vec![];
                self.traverse(p, span, |_, v| {
                    output.push(v);
                    Ok(false)
                })?;
                Value::array(output, span)?
            }
            (Value::Iterator(p, _), "sum" | "product") => {
                let mut acc = args.pop().expect("typed identity");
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
                    if best
                        .as_ref()
                        .is_none_or(|(prior, _)| order(&key, prior) == wanted)
                    {
                        best = Some((key, v));
                    }
                    Ok(false)
                })?;
                optional(best.map(|(_, v)| v), span)?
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
            (Value::Iterator(p, _), "try_fold") => {
                let f = args.pop().unwrap();
                let mut acc = args.pop().unwrap();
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
                let f = args.pop().unwrap();
                let mut acc = args.pop().unwrap();
                self.traverse(p, span, |vm, v| {
                    acc = vm.apply(&f, vec![std::mem::replace(&mut acc, UNIT), v], span)?;
                    Ok(false)
                })?;
                acc
            }
            (Value::Iterator(p, _), "zip" | "chain" | "flat_map" | "rev") => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let source = match op {
                    "zip" => Source::Zip(p.clone(), args[0].pipeline().0),
                    "chain" => Source::Chain(p.clone(), args[0].pipeline().0),
                    "flat_map" => Source::FlatMap(p.clone(), args.pop().unwrap()),
                    _ => Source::Reverse(p.clone()),
                };
                Value::Iterator(source.pipeline(), depth)
            }
            (Value::Iterator(p, _), _) => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let stage = match op {
                    "enumerate" => Stage::Enumerate(0),
                    "map" => Stage::Map(args.pop().unwrap()),
                    "filter" => Stage::Filter(args.pop().unwrap()),
                    "filter_map" => Stage::FilterMap(args.pop().unwrap()),
                    "skip_while" => Stage::SkipWhile(args.pop()),
                    "take_while" => Stage::TakeWhile(args.pop().unwrap()),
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
