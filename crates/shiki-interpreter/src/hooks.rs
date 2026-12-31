//! Runtime side of the standard traits (ADR 0104), shared by the reference
//! evaluator and the ahead-of-time runtime. The checker turns every use of a
//! standard trait into a call of a hook method (`@cmp`, `@add#F64`) or of a
//! static intrinsic (`@static`). A source implementation answers a hook
//! first; the built-in behaviour below answers every other value.
use crate::operations::{Operations, optional, order};
use crate::value::{Value, ValueMap};
use shiki_syntax::{Diagnostic, Dtype, Fallible, Literal, Span, TUPLE, Width};
use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

const UNIT: Value = Value::Lit(Literal::Unit);

/// Whether `op` names a standard-trait hook, as opposed to another internal
/// method such as the unit conversion `@to` (ADR 0017).
pub fn is_hook(op: &str) -> bool {
    let Some(name) = op.strip_prefix('@') else {
        return false;
    };
    matches!(
        name.split('#').next().unwrap_or(name),
        "eq" | "ne"
            | "hash"
            | "cmp"
            | "lt"
            | "le"
            | "gt"
            | "ge"
            | "min"
            | "max"
            | "clamp"
            | "to_string"
            | "default"
            | "from"
            | "try_from"
            | "parse"
            | "next"
            | "into_iter"
            | "add"
            | "sub"
            | "mul"
            | "div"
            | "rem"
            | "neg"
            | "index"
            | "message"
            | "source"
    )
}

/// The last segment of a qualified type or variant name.
fn short(name: &str) -> &str {
    name.rsplit("::").next().unwrap_or(name)
}

/// Whether `v` belongs to a nominal type, whose standard-trait behaviour
/// may come from a source implementation.
pub(crate) fn nominal(v: &Value) -> bool {
    match v {
        Value::Record(name, ..) => crate::value::exact_kind(name).is_none(),
        Value::Variant(tag, ..) => {
            !matches!(tag.as_str(), TUPLE | "Some" | "None" | "Ok" | "Err")
                && !shiki_syntax::is_reverse(tag)
        }
        _ => false,
    }
}

/// Whether ordering `v` may run a source `cmp` implementation.
pub(crate) fn hooked(v: &Value) -> bool {
    match v {
        _ if nominal(v) => true,
        Value::Variant(_, xs, _) => crate::grow_stack(|| xs.iter().any(hooked)),
        Value::Array(xs, _) => crate::grow_stack(|| (0..xs.len()).any(|i| hooked(&xs.item(i)))),
        _ => false,
    }
}

/// The order of `Ord` (ADR 0104): a source `cmp` for nominal values, then
/// tuples, arrays, `Option` and `Result` from the left, then the built-in
/// order of ADR 0091 for every other value.
pub(crate) fn compare<M: Operations>(
    vm: &mut M,
    a: &Value,
    b: &Value,
    span: Span,
) -> Result<Ordering, M::Error> {
    if nominal(a) {
        let result = vm.call_method(a.clone(), "@cmp", vec![b.clone()], span)?;
        return Ok(result.integer().cmp(&0));
    }
    nested(vm, a, b, span)
}

fn lexicographic<M: Operations>(
    vm: &mut M,
    xs: impl ExactSizeIterator<Item = Value>,
    ys: impl ExactSizeIterator<Item = Value>,
    span: Span,
) -> Result<Ordering, M::Error> {
    let (n, m) = (xs.len(), ys.len());
    for (x, y) in xs.zip(ys) {
        let o = compare(vm, &x, &y, span)?;
        if o.is_ne() {
            return Ok(o);
        }
    }
    Ok(n.cmp(&m))
}

/// The rank of a built-in variant: `None < Some`, `Ok < Err`.
fn rank(tag: &str) -> u8 {
    u8::from(matches!(tag, "Some" | "Err"))
}

fn nested<M: Operations>(
    vm: &mut M,
    a: &Value,
    b: &Value,
    span: Span,
) -> Result<Ordering, M::Error> {
    // Nested values recurse once per level (ADR 0159).
    crate::grow_stack(|| nested_order(vm, a, b, span))
}

fn nested_order<M: Operations>(
    vm: &mut M,
    a: &Value,
    b: &Value,
    span: Span,
) -> Result<Ordering, M::Error> {
    match (a, b) {
        (Value::Variant(tag, xs, _), Value::Variant(_, ys, _))
            if shiki_syntax::is_reverse(tag) && xs.len() == 1 && ys.len() == 1 =>
        {
            compare(vm, &ys[0], &xs[0], span)
        }
        (Value::Variant(t, xs, _), Value::Variant(u, ys, _)) if !nominal(a) => {
            let by_tag = rank(t).cmp(&rank(u));
            if by_tag.is_ne() {
                return Ok(by_tag);
            }
            lexicographic(vm, xs.iter().cloned(), ys.iter().cloned(), span)
        }
        (Value::Array(xs, _), Value::Array(ys, _)) => lexicographic(
            vm,
            (0..xs.len()).map(|i| xs.item(i)),
            (0..ys.len()).map(|i| ys.item(i)),
            span,
        ),
        (Value::Lit(Literal::Unit), Value::Lit(Literal::Unit)) => Ok(Ordering::Equal),
        _ if nominal(a) => Ok(structural(a, b)),
        _ => Ok(order(a, b)),
    }
}

/// The canonical order of hashable values: Map and Set keys of nominal
/// types iterate in this order on every target. Names compare by their
/// last segment, record fields by name, then values from the left.
pub(crate) fn structural(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Lit(_), Value::Lit(_)) => structural_order(a, b),
        // Nested values recurse once per level (ADR 0159).
        _ => crate::grow_stack(|| structural_order(a, b)),
    }
}

// Hash and compare immutable Tensor contents, never their device handles.
// Equal signed zeros must contribute identical words.
fn tensor_words(data: &crate::science::Data) -> impl Iterator<Item = u64> + '_ {
    data.values
        .iter()
        .map(|&x| if x == 0. { 0 } else { x.to_bits() })
}

// ADR 0440. The evaluator keeps decimal text. Stage 2 Core can also use
// the Native facade, whose Bytes hold ASCII Ints or signed bigint-le.
pub(crate) fn bigint_order(
    name: &str,
    xs: &crate::value::Fields,
    ys: &crate::value::Fields,
) -> Option<Ordering> {
    if !matches!(name, "std::exact::BigInt" | "std.exact::BigInt") {
        return None;
    }
    fn payload(fields: &crate::value::Fields) -> Option<&[u8]> {
        if fields.len() != 1 {
            return None;
        }
        if let Some(Value::Lit(Literal::String(text))) = fields.get("canonical") {
            let bytes = text.as_bytes();
            let digits = bytes.strip_prefix(b"-").unwrap_or(bytes);
            return (matches!(digits, b"0" | [b'1'..=b'9', ..])
                && digits.iter().all(u8::is_ascii_digit))
            .then_some(bytes);
        }
        let Value::Record(_, bytes, _) = fields.get("encoded")? else {
            return None;
        };
        let Value::Array(crate::array::Buffer::Bytes(raw), _) = bytes.get("raw")? else {
            return None;
        };
        Some(raw.bytes())
    }
    let (x, y) = (payload(xs)?, payload(ys)?);
    let negative = |bytes: &[u8]| matches!(bytes.first(), Some(1 | b'-'));
    let packed = |bytes: &[u8]| matches!(bytes.first(), Some(0 | 1));
    if negative(x) != negative(y) {
        return Some(negative(y).cmp(&negative(x)));
    }
    let magnitude = packed(x)
        .cmp(&packed(y))
        .then_with(|| x.len().cmp(&y.len()))
        .then_with(|| {
            if packed(x) {
                x.iter().rev().cmp(y.iter().rev())
            } else {
                x.cmp(y)
            }
        });
    Some(if negative(x) {
        magnitude.reverse()
    } else {
        magnitude
    })
}

fn structural_order(a: &Value, b: &Value) -> Ordering {
    fn all(
        xs: impl ExactSizeIterator<Item = Value>,
        ys: impl ExactSizeIterator<Item = Value>,
    ) -> Ordering {
        let (n, m) = (xs.len(), ys.len());
        xs.zip(ys)
            .map(|(x, y)| structural(&x, &y))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| n.cmp(&m))
    }
    match (a, b) {
        (Value::Record(n, xs, _), Value::Record(m, ys, _)) => {
            if n == m
                && let Some(order) = bigint_order(n, xs, ys)
            {
                return order;
            }
            short(n).cmp(short(m)).then_with(|| {
                // The seed's @bigint: storage prefix must not move a field
                // ahead of earlier names in a multi-field key.
                xs.written()
                    .zip(ys.written())
                    .map(|((k, x), (l, y))| k.cmp(l).then_with(|| structural(x, y)))
                    .find(|o| o.is_ne())
                    .unwrap_or_else(|| xs.len().cmp(&ys.len()))
            })
        }
        // By the name in the source: a variant that several enums declare
        // has a tag with its enum's name in front.
        (Value::Variant(n, xs, _), Value::Variant(m, ys, _)) => shiki_syntax::variant_name(n)
            .cmp(shiki_syntax::variant_name(m))
            .then_with(|| all(xs.iter().cloned(), ys.iter().cloned())),
        (Value::Array(xs, _), Value::Array(ys, _)) => all(
            (0..xs.len()).map(|i| xs.item(i)),
            (0..ys.len()).map(|i| ys.item(i)),
        ),
        (Value::Lit(Literal::Unit), Value::Lit(Literal::Unit)) => Ordering::Equal,
        (Value::Lit(_), Value::Lit(_)) => order(a, b),
        (Value::Data(x), Value::Data(y))
            if matches!(x.spec, shiki_syntax::Numeric::Tensor(..))
                && matches!(y.spec, shiki_syntax::Numeric::Tensor(..)) =>
        {
            x.spec
                .to_string()
                .cmp(&y.spec.to_string())
                .then_with(|| tensor_words(x).cmp(tensor_words(y)))
        }
        // Not hashable: only reached by an unchecked comparison.
        _ => Ordering::Equal,
    }
}

/// The canonical text of a hashable value, identical on every target.
fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Lit(_) => canonical_text(v, out),
        // Nested values recurse once per level (ADR 0159).
        _ => crate::grow_stack(|| canonical_text(v, out)),
    }
}

fn canonical_text(v: &Value, out: &mut String) {
    use std::fmt::Write;
    match v {
        Value::Lit(Literal::Int(n)) => write!(out, "i{n};").unwrap(),
        Value::Lit(Literal::Fixed(n)) => write!(out, "i{n};").unwrap(),
        Value::Lit(Literal::Bool(b)) => out.push_str(if *b { "t;" } else { "f;" }),
        Value::Lit(Literal::Char(c)) => write!(out, "s1:{c}").unwrap(),
        Value::Lit(Literal::String(s)) => write!(out, "s{}:{s}", s.chars().count()).unwrap(),
        Value::Lit(Literal::Unit) => out.push_str("u;"),
        Value::Record(name, fields, _) => {
            write!(out, "r{}{{", short(name)).unwrap();
            for (k, x) in fields.written() {
                write!(out, "{k}=").unwrap();
                canonical(x, out);
            }
            out.push('}');
        }
        Value::Variant(tag, xs, _) => {
            write!(out, "v{}(", short(tag)).unwrap();
            for x in xs.iter() {
                canonical(x, out);
            }
            out.push(')');
        }
        Value::Array(xs, _) => {
            out.push('[');
            for i in 0..xs.len() {
                canonical(&xs.item(i), out);
            }
            out.push(']');
        }
        Value::Data(d) if matches!(d.spec, shiki_syntax::Numeric::Tensor(..)) => {
            write!(out, "{}[", d.spec).unwrap();
            for word in tensor_words(d) {
                write!(out, "{word:016x}").unwrap();
            }
            out.push(']');
        }
        _ => out.push('?'),
    }
}

/// `Hash.hash`: 64-bit FNV-1a of the canonical text, as a signed Int.
pub(crate) fn hash(v: &Value) -> i64 {
    let mut text = String::new();
    canonical(v, &mut text);
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        h ^= u64::from(byte);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h as i64
}

/// The built-in answer to a hook method that no source implementation
/// provides (ADR 0104).
pub(crate) fn builtin<M: Operations>(
    vm: &mut M,
    base: Value,
    op: &str,
    args: Vec<Value>,
    span: Span,
) -> Result<Value, M::Error> {
    let name = op.split('#').next().unwrap_or(op);
    let int = |n: i64| Value::Lit(Literal::Int(n));
    let bool = |b: bool| Value::Lit(Literal::Bool(b));
    Ok(match name {
        "@cmp" => {
            // Reached for nominal values only without a `cmp`: never for a
            // checked program, but never recursive either.
            let o = if nominal(&base) {
                structural(&base, &args[0])
            } else {
                nested(vm, &base, &args[0], span)?
            };
            int(o as i64)
        }
        "@lt" | "@le" | "@gt" | "@ge" => {
            let o = compare(vm, &base, &args[0], span)?;
            bool(match name {
                "@lt" => o.is_lt(),
                "@le" => o.is_le(),
                "@gt" => o.is_gt(),
                _ => o.is_ge(),
            })
        }
        "@eq" => bool(base == args[0]),
        "@ne" => bool(base != args[0]),
        "@hash" => int(hash(&base)),
        "@to_string" => {
            if let Value::Data(d) = &base
                && d.nodes.is_some()
            {
                crate::autodiff::unsupported();
            }
            Value::Lit(Literal::String(base.to_string().into()))
        }
        "@min" => {
            let other = args.into_iter().next().unwrap();
            if compare(vm, &other, &base, span)?.is_lt() {
                other
            } else {
                base
            }
        }
        "@max" => {
            let other = args.into_iter().next().unwrap();
            if compare(vm, &other, &base, span)?.is_lt() {
                base
            } else {
                other
            }
        }
        "@clamp" => {
            let mut args = args.into_iter();
            let (low, high) = (args.next().unwrap(), args.next().unwrap());
            if compare(vm, &low, &high, span)?.is_gt() {
                return Err(Diagnostic::new("SHK-R003", span, "clamp bounds out of order").into());
            }
            if compare(vm, &base, &low, span)?.is_lt() {
                low
            } else if compare(vm, &base, &high, span)?.is_gt() {
                high
            } else {
                base
            }
        }
        "@source" => optional(None, span)?,
        "@add" | "@sub" | "@mul" | "@div" | "@rem" => {
            let symbol = match name {
                "@add" => "+",
                "@sub" => "-",
                "@mul" => "*",
                "@div" => "/",
                _ => "%",
            };
            vm.arithmetic(base, symbol, args.into_iter().next().unwrap(), span)?
        }
        "@neg" => base.unary("-", span)?,
        _ => unreachable!("checked hook {op}"),
    })
}

/// A type descriptor of the checker: `Int`, `Array[Int]`, `@tuple[A,B]`
/// or a nominal type with its arguments.
pub(crate) fn parse_descriptor(desc: &str) -> (&str, Vec<&str>) {
    let Some(open) = desc.find('[') else {
        return (desc, vec![]);
    };
    let inner = &desc[open + 1..desc.len() - 1];
    let mut args = vec![];
    let (mut depth, mut start) = (0usize, 0usize);
    for (i, c) in inner.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth -= 1,
            ',' if depth == 0 => {
                args.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    args.push(&inner[start..]);
    (&desc[..open], args)
}

fn text(v: &Value) -> &str {
    match v {
        Value::Lit(Literal::String(s)) => s,
        _ => unreachable!("checked descriptor"),
    }
}

fn ok(v: Value, span: Span) -> Result<Value, Diagnostic> {
    Value::variant("Ok", vec![v], span)
}

fn err(message: String, span: Span) -> Result<Value, Diagnostic> {
    Value::variant(
        "Err",
        vec![Value::Lit(Literal::String(message.into()))],
        span,
    )
}

/// `T.default()`, `T.parse(s)` and the built-in `From`/`TryFrom`
/// conversions, for the type that `desc` describes.
pub fn static_call<M: Operations>(
    vm: &mut M,
    mut args: Vec<Value>,
    span: Span,
) -> Result<Value, M::Error> {
    if let Some(symbol) = operator(text(&args[1])) {
        return witnessed_operator(vm, args, symbol, span);
    }
    let rest = args.split_off(2);
    let (desc, member) = (text(&args[0]).to_owned(), text(&args[1]).to_owned());
    let (head, params) = parse_descriptor(&desc);
    let lit = Value::Lit;
    Ok(match member.as_str() {
        "@default" => match head {
            "Int" => lit(Literal::Int(0)),
            "F64" => lit(Literal::Float(0.0)),
            "Bool" => lit(Literal::Bool(false)),
            "Char" => lit(Literal::Char('\0')),
            "String" => lit(Literal::String(String::new().into())),
            "Unit" => UNIT,
            "Array" => Value::array(vec![], span)?,
            "Option" => optional(None, span)?,
            "Map" => Value::Map(Arc::new(ValueMap::new()), 1),
            "Set" => Value::Set(Default::default()),
            TUPLE => {
                let mut items = vec![];
                for p in params {
                    let d = Value::Lit(Literal::String(p.into()));
                    let m = Value::Lit(Literal::String("@default".into()));
                    items.push(static_call(vm, vec![d, m], span)?);
                }
                Value::variant(TUPLE, items, span)?
            }
            _ if let Some(w) = Width::named(head) => {
                lit(Literal::Fixed(Box::new(w.from_int(0).unwrap())))
            }
            _ if let Some(dt) = Dtype::named(head) => lit(Literal::Narrow(dt, 0.0)),
            _ => user(vm, head, &params, "@default", rest, span)?,
        },
        "@parse" => {
            let s = text(&rest[0]).to_owned();
            let parsed = match head {
                "Int" => s.parse::<i64>().ok().map(|n| lit(Literal::Int(n))),
                "F64" => s
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map(|x| lit(Literal::Float(x))),
                "Bool" => match s.as_str() {
                    "true" => Some(lit(Literal::Bool(true))),
                    "false" => Some(lit(Literal::Bool(false))),
                    _ => None,
                },
                "Char" => {
                    let mut chars = s.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => Some(lit(Literal::Char(c))),
                        _ => None,
                    }
                }
                "String" => Some(lit(Literal::String(s.clone().into()))),
                _ if let Some(w) = Width::named(head) => {
                    w.parse(&s, 10).map(|x| lit(Literal::Fixed(Box::new(x))))
                }
                _ if let Some(dt) = Dtype::named(head) => s
                    .parse::<f64>()
                    .ok()
                    .filter(|x| x.is_finite())
                    .map(|x| lit(Literal::Narrow(dt, dt.round(x)))),
                _ => return user(vm, head, &params, "@parse", rest, span),
            };
            match parsed {
                Some(v) => ok(v, span)?,
                None => err(format!("cannot parse '{s}' as {head}"), span)?,
            }
        }
        "@from" => builtin_from(&rest[0], head).expect("checked conversion"),
        "@try_from" => {
            let (shown, converted) = builtin_try_from(&rest[0], head).expect("checked conversion");
            match converted {
                Some(v) => ok(v, span)?,
                None => err(format!("{shown} is out of range for {head}"), span)?,
            }
        }
        _ if let Some(src) = member.strip_prefix("@from#") => {
            if desc == src {
                rest.into_iter().next().unwrap()
            } else if let Some(v) = builtin_from(&rest[0], head) {
                v
            } else {
                user(vm, head, &params, &member, rest, span)?
            }
        }
        _ if let Some(src) = member.strip_prefix("@try_from#") => {
            if desc != src
                && (head == "Int" || Width::named(head).is_some())
                && let Some((shown, converted)) = builtin_try_from(&rest[0], head)
            {
                match converted {
                    Some(v) => ok(v, span)?,
                    None => err(format!("{shown} is out of range for {head}"), span)?,
                }
            } else if desc == src {
                user(vm, head, &params, "@try_from", rest, span)?
            } else {
                user(vm, head, &params, &member, rest, span)?
            }
        }
        // An associated function of a source trait (#215).
        _ => user(vm, head, &params, &member, rest, span)?,
    })
}

fn builtin_from(val: &Value, head: &str) -> Option<Value> {
    let lit = Value::Lit;
    Some(match (val, head) {
        (Value::Lit(Literal::Fixed(x)), "Int") => lit(Literal::Int(x.to_int()?)),
        (Value::Lit(Literal::Fixed(x)), "F64") => lit(Literal::Float(x.to_f64())),
        (Value::Lit(Literal::Fixed(x)), _) if let Some(w) = Width::named(head) => {
            lit(Literal::Fixed(Box::new(x.convert(w)?)))
        }
        (Value::Lit(Literal::Int(n)), _) if let Some(w) = Width::named(head) => {
            lit(Literal::Fixed(Box::new(w.from_int(*n)?)))
        }
        (Value::Lit(Literal::Narrow(_, x)), "F64") => lit(Literal::Float(*x)),
        (Value::Lit(Literal::Narrow(_, x)), _) if let Some(dt) = Dtype::named(head) => {
            lit(Literal::Narrow(dt, *x))
        }
        (Value::Lit(Literal::Char(c)), "String") => lit(Literal::String(c.to_string().into())),
        _ => return None,
    })
}

fn builtin_try_from(val: &Value, head: &str) -> Option<(String, Option<Value>)> {
    let lit = Value::Lit;
    Some(match (val, head) {
        (Value::Lit(Literal::Int(n)), _) if Width::named(head).is_some() => (
            n.to_string(),
            Width::named(head)
                .and_then(|w| w.from_int(*n))
                .map(|x| lit(Literal::Fixed(Box::new(x)))),
        ),
        (Value::Lit(Literal::Fixed(x)), "Int") => {
            (x.to_string(), x.to_int().map(|n| lit(Literal::Int(n))))
        }
        (Value::Lit(Literal::Fixed(x)), _) if Width::named(head).is_some() => (
            x.to_string(),
            Width::named(head)
                .and_then(|w| w.parse(&x.to_string(), 10))
                .map(|x| lit(Literal::Fixed(Box::new(x)))),
        ),
        _ => return None,
    })
}

/// The operator of an arithmetic hook (`@add` is `+`), `-` for `@neg`.
fn operator(hook: &str) -> Option<&'static str> {
    Some(match hook {
        "@add" => "+",
        "@sub" => "-",
        "@mul" => "*",
        "@div" => "/",
        "@rem" => "%",
        "@neg" => "-",
        _ => return None,
    })
}

/// `a op b` or `-a` inside a generic function, through an operator bound
/// whose parameter's witness is `args[0]` (ADR 0163). A fixed-width integer
/// follows its width's rule, as the same operator outside a generic function
/// does; every other type dispatches on the value as a hook method.
fn witnessed_operator<M: Operations>(
    vm: &mut M,
    args: Vec<Value>,
    symbol: &str,
    span: Span,
) -> Result<Value, M::Error> {
    let mut args = args.into_iter();
    let (desc, hook) = (args.next().unwrap(), args.next().unwrap());
    let base = args.next().unwrap();
    let right = args.next();
    let fixed = Width::named(text(&desc)).is_some();
    match right {
        Some(right) if fixed => vm.arithmetic(base, symbol, right, span),
        None if fixed => Ok(base.unary("-", span)?),
        _ => vm.call_method(base, text(&hook), right.into_iter().collect(), span),
    }
}

/// A static method of a source implementation, with the witnesses of the
/// receiver's type arguments (const arguments carry none).
fn user<M: Operations>(
    vm: &mut M,
    head: &str,
    params: &[&str],
    member: &str,
    mut args: Vec<Value>,
    span: Span,
) -> Result<Value, M::Error> {
    for p in params {
        if !p.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            args.push(Value::Lit(Literal::String((*p).into())));
        }
    }
    // A tuple's implementations are keyed by its length (ADR 0174).
    let owner = if head == TUPLE {
        format!("{TUPLE}{}", params.len())
    } else {
        head.to_owned()
    };
    vm.apply(&Value::NamedFn(format!("{owner}.{member}")), args, span)
}

/// Map and Set keys of nominal types, ordered by [`structural`].
#[derive(Clone)]
pub struct Data(pub Value);

impl PartialEq for Data {
    fn eq(&self, other: &Self) -> bool {
        structural(&self.0, &other.0).is_eq()
    }
}
impl Eq for Data {}
impl PartialOrd for Data {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Data {
    fn cmp(&self, other: &Self) -> Ordering {
        structural(&self.0, &other.0)
    }
}
impl Hash for Data {
    fn hash<H: Hasher>(&self, state: &mut H) {
        structural_hash(&self.0, state);
    }
}

/// Consistent with [`structural`]: equal values produce identical hashes.
fn structural_hash<H: Hasher>(v: &Value, state: &mut H) {
    match v {
        Value::Lit(_) => structural_hash_inner(v, state),
        _ => crate::grow_stack(|| structural_hash_inner(v, state)),
    }
}

fn structural_hash_inner<H: Hasher>(v: &Value, state: &mut H) {
    match v {
        Value::Record(n, xs, _) => {
            state.write_u8(0);
            short(n).hash(state);
            state.write_usize(xs.len());
            for (k, x) in xs.iter() {
                k.hash(state);
                structural_hash(x, state);
            }
        }
        Value::Variant(n, xs, _) => {
            state.write_u8(1);
            short(n).hash(state);
            state.write_usize(xs.len());
            for x in xs.iter() {
                structural_hash(x, state);
            }
        }
        Value::Array(xs, _) => {
            state.write_u8(2);
            state.write_usize(xs.len());
            for i in 0..xs.len() {
                structural_hash(&xs.item(i), state);
            }
        }
        Value::Lit(l) => {
            state.write_u8(3);
            match l {
                Literal::Unit => state.write_u8(0),
                Literal::Int(n) => {
                    state.write_u8(1);
                    state.write_i64(*n);
                }
                Literal::Bool(b) => {
                    state.write_u8(2);
                    state.write_u8(u8::from(*b));
                }
                Literal::Char(c) => {
                    state.write_u8(3);
                    state.write_u32(*c as u32);
                }
                Literal::Fixed(n) => {
                    state.write_u8(4);
                    n.hash(state);
                }
                Literal::String(s) => {
                    state.write_u8(5);
                    s.as_str().hash(state);
                }
                Literal::Float(x) => {
                    state.write_u8(6);
                    let bits = if x.is_nan() {
                        0x7ff8_0000_0000_0000u64
                    } else {
                        x.to_bits()
                    };
                    state.write_u64(bits);
                }
                Literal::Narrow(_, x) => {
                    state.write_u8(7);
                    let bits = if x.is_nan() {
                        0x7ff8_0000_0000_0000u64
                    } else {
                        x.to_bits()
                    };
                    state.write_u64(bits);
                }
            }
        }
        Value::Data(d) if matches!(d.spec, shiki_syntax::Numeric::Tensor(..)) => {
            state.write_u8(5);
            d.spec.to_string().hash(state);
            for word in tensor_words(d) {
                state.write_u64(word);
            }
        }
        _ => state.write_u8(4),
    }
}

/// The runtime owner of a built-in value, for standard-trait impls whose
/// target is a built-in type (`impl Mul[Vec2] for F64`).
pub fn literal_owner(l: &Literal) -> Option<&'static str> {
    Some(match l {
        Literal::Int(_) => "Int",
        Literal::Float(_) => "F64",
        Literal::Bool(_) => "Bool",
        Literal::Char(_) => "Char",
        Literal::String(_) => "String",
        Literal::Unit => "Unit",
        Literal::Fixed(x) => fixed_owner(x.width()),
        _ => return None,
    })
}

/// Whether `op` is a source-trait method under its qualified runtime name
/// (`show#Show`, ADR 0160), as opposed to a standard-trait hook.
pub fn qualified(op: &str) -> bool {
    !op.starts_with('@') && op.contains('#')
}

/// The runtime owner of a built-in value for source-trait methods
/// (ADR 0174), matching `trait_owner` in the checker: `Int`, `U8`,
/// `String`, `Array`, `Map`, `Option`, `@tuple2`.
pub fn value_owner(v: &Value) -> Option<&'static str> {
    const TUPLES: [&str; 13] = [
        "", "", "@tuple2", "@tuple3", "@tuple4", "@tuple5", "@tuple6", "@tuple7", "@tuple8",
        "@tuple9", "@tuple10", "@tuple11", "@tuple12",
    ];
    match v {
        Value::Lit(l) => literal_owner(l),
        // An F64 that `grad` tracks.
        Value::Tracked(..) => Some("F64"),
        Value::Array(..) => Some("Array"),
        Value::Map(..) => Some("Map"),
        Value::Set(..) => Some("Set"),
        Value::Variant(tag, xs, _) => match tag.as_str() {
            "Some" | "None" => Some("Option"),
            "Ok" | "Err" => Some("Result"),
            TUPLE => TUPLES.get(xs.len()).copied().filter(|o| !o.is_empty()),
            _ => None,
        },
        _ => None,
    }
}

fn fixed_owner(w: Width) -> &'static str {
    match w {
        Width::I8 => "I8",
        Width::I16 => "I16",
        Width::I32 => "I32",
        Width::I128 => "I128",
        Width::U8 => "U8",
        Width::U16 => "U16",
        Width::U32 => "U32",
        Width::U64 => "U64",
        Width::U128 => "U128",
    }
}

/// `@iterate(v)`: a lazy `Iterator` over a value whose type implements the
/// standard `Iterator` trait. Each step calls its `next` (ADR 0104).
/// The operations of `Cell[T]` (ADR 0148): `@cell(op, cell, args...)`.
/// `update` moves the payload into its pure callback, so an array or map in
/// the cell is updated in place when nothing else shares it.
pub fn cell<M: Operations>(
    vm: &mut M,
    mut args: Vec<Value>,
    span: Span,
) -> Result<Value, M::Error> {
    let op = text(&args[0]).to_owned();
    if op == "new" {
        let v = args.pop().expect("checked Cell.new");
        return Ok(Value::Cell(Arc::new(std::sync::Mutex::new(Some(v)))));
    }
    let Value::Cell(slot) = &args[1] else {
        unreachable!("checked Cell receiver")
    };
    let slot = slot.clone();
    let lock = |slot: &std::sync::Mutex<Option<Value>>| {
        slot.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    };
    let emptied = || {
        Diagnostic::new(
            "SHK-R003",
            span,
            "the Cell lost its value when an earlier update callback failed",
        )
    };
    let put = |slot: &std::sync::Mutex<Option<Value>>, v: Value| {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v);
    };
    match op.as_str() {
        "get" => Ok(cell_get(&args[1], span)?),
        "set" => {
            let v = args.pop().expect("checked Cell.set");
            cell_set(&args[1], v);
            Ok(UNIT)
        }
        "replace" => {
            let v = args.pop().expect("checked Cell.replace");
            let old = lock(&slot).ok_or_else(emptied)?;
            put(&slot, v);
            Ok(old)
        }
        "update" => {
            let f = args.pop().expect("checked Cell.update");
            let old = lock(&slot).ok_or_else(emptied)?;
            let new = vm.apply(&f, vec![old], span)?;
            put(&slot, new);
            Ok(UNIT)
        }
        _ => unreachable!("checked Cell operation"),
    }
}

/// `c.get()` on a cell (ADR 0148), which native code also calls without
/// the generic intrinsic (ADR 0233).
pub fn cell_get(cell: &Value, span: Span) -> Fallible<Value> {
    let Value::Cell(slot) = cell else {
        unreachable!("checked Cell receiver")
    };
    let guard = slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.clone().ok_or_else(|| {
        Diagnostic::new(
            "SHK-R003",
            span,
            "the Cell lost its value when an earlier update callback failed",
        )
    })
}

/// `c.set(v)` on a cell, as [`cell_get`].
pub fn cell_set(cell: &Value, v: Value) {
    let Value::Cell(slot) = cell else {
        unreachable!("checked Cell receiver")
    };
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(v);
}

/// `collect()` into `Result[Array[T], E]` or `Option[Array[T]]` (#215):
/// the first `Err` or `None` of the collected items, otherwise every payload
/// in an `Ok` or a `Some` (the tag of the second argument).
pub fn iterate(mut args: Vec<Value>, span: Span) -> Result<Value, Diagnostic> {
    let state = args.pop().unwrap();
    let depth = Value::depth(std::iter::once(&state), span)?;
    Ok(Value::Iterator(
        crate::value::Source::Unfold(state).pipeline(),
        depth,
    ))
}
