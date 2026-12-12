//! Common operations for the reference evaluator and ahead-of-time runtime.
use crate::value::{Key, Pipeline, Source, Stage, Value};
use shiki_syntax::{Diagnostic, Dtype, Literal, Span, Width};
use std::sync::Arc;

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
    fn apply(&mut self, fun: &Value, args: Vec<Value>, span: Span) -> Result<Value, Self::Error>;

    // Each traversal owns its counters. Stop before pulling another element
    // as soon as any take stage has consumed its quota, even before a filter.
    fn traverse(
        &mut self,
        pipeline: &Pipeline,
        span: Span,
        mut consume: impl FnMut(&mut Self, Value) -> Result<bool, Self::Error>,
    ) -> Result<(), Self::Error> {
        if matches!(pipeline.source, Source::Generator(..)) {
            return self.traverse_generator(pipeline, span, consume);
        }
        let mut stages = pipeline.stages.clone();
        let mut items = pipeline.source.iter();
        while let Some(v) = self.next_item(&mut stages, span, |_| Ok(items.next()))? {
            if consume(self, v)? {
                break;
            }
        }
        Ok(())
    }

    // Each execution engine owns its resumable frames and close protocol.
    fn traverse_generator(
        &mut self,
        pipeline: &Pipeline,
        span: Span,
        consume: impl FnMut(&mut Self, Value) -> Result<bool, Self::Error>,
    ) -> Result<(), Self::Error>;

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
            (Value::Array(xs, _), "push") => {
                let mut items = xs.to_vec();
                items.push(args.pop().unwrap());
                Value::array(items, span)?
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
                items.sort_by(|a, b| match (a, b) {
                    (Value::Lit(Literal::Narrow(_, x)), Value::Lit(Literal::Narrow(_, y))) => {
                        x.total_cmp(y)
                    }
                    (x, y) if x.float().is_some() => {
                        x.float().unwrap().total_cmp(&y.float().unwrap())
                    }
                    _ => Key::from_value(a).cmp(&Key::from_value(b)),
                });
                Value::array(items, span)?
            }
            (Value::Array(xs, _), "first") => optional(xs.first().cloned(), span)?,
            (Value::Array(xs, _), "last") => optional(xs.last().cloned(), span)?,
            (Value::Array(xs, _), "len") => Value::Lit(Literal::Int(xs.len() as i64)),
            (Value::Array(xs, _), "get") => {
                let index = usize::try_from(args[0].integer()).ok();
                optional(index.and_then(|i| xs.get(i)).cloned(), span)?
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
            (Value::Map(m, d), "values") => {
                Value::Iterator(Source::Values(m.clone()).pipeline(), *d)
            }
            (Value::Array(..) | Value::Set(_), "iter") | (Value::Map(..), "keys") => {
                let (p, d) = base.pipeline();
                Value::Iterator(p, d)
            }
            (Value::Iterator(p, _), "collect") => {
                let mut output = vec![];
                self.traverse(p, span, |_, v| {
                    output.push(v);
                    Ok(false)
                })?;
                Value::array(output, span)?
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
            (Value::Iterator(p, _), _) => {
                let depth = Value::depth(std::iter::once(&base).chain(args.iter()), span)?;
                let stage = match op {
                    "enumerate" => Stage::Enumerate(0),
                    "map" => Stage::Map(args.pop().unwrap()),
                    "filter" => Stage::Filter(args.pop().unwrap()),
                    "filter_map" => Stage::FilterMap(args.pop().unwrap()),
                    "skip_while" => Stage::SkipWhile(args.pop()),
                    "take_while" => Stage::TakeWhile(args.pop().unwrap()),
                    "take" | "skip" => {
                        let n = u64::try_from(args[0].integer()).map_err(|_| {
                            Diagnostic::new("SHK-R007", span, format!("invalid {op} count"))
                        })?;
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
