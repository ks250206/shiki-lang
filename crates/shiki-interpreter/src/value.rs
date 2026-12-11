use shiki_syntax::{Closure, Diagnostic, Fallible, Literal, Span};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
    rc::Rc,
};

// Values can share immutable subtrees. There are no back references to mutable
// environments, so the heap is acyclic and Rc can reclaim it deterministically.
#[derive(Clone)]
pub enum Value {
    Lit(Literal),
    Array(Rc<[Value]>, usize),
    NamedFn(String),
    Closure(Rc<Closure>, Rc<HashMap<String, Value>>, usize),
    Iterator(Rc<Pipeline>, usize),
    Variant(String, Rc<[Value]>, usize),
    Record(String, Rc<BTreeMap<String, Value>>, usize),
}

#[derive(Clone)]
pub struct Pipeline {
    pub source: Rc<[Value]>,
    pub stages: Vec<Stage>,
}

#[derive(Clone)]
pub enum Stage {
    Map(Value),
    Filter(Value),
    Take(usize),
}

// The checker excludes functions and iterators, including inside aggregates.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Lit(a), Self::Lit(b)) => a == b,
            (Self::Array(a, _), Self::Array(b, _)) => a == b,
            (Self::Record(n, a, _), Self::Record(m, b, _)) => n == m && a == b,
            (Self::Variant(n, a, _), Self::Variant(m, b, _)) => n == m && a == b,
            _ => false,
        }
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Literal::*;
        match self {
            Self::Lit(l) => match l {
                Unit => f.write_str("()"),
                Int(i) => i.fmt(f),
                Float(n) => n.fmt(f),
                Bool(b) => b.fmt(f),
                String(s) => s.fmt(f),
                Char(c) => c.fmt(f),
            },
            Self::Closure(..) | Self::NamedFn(_) => f.write_str("<function>"),
            Self::Iterator(..) => f.write_str("<iterator>"),
            Self::Array(xs, _) => {
                f.write_str("[")?;
                for (i, v) in xs.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    v.fmt(f)?;
                }
                f.write_str("]")
            }
            Self::Variant(tag, args, _) => {
                f.write_str(tag.rsplit("::").next().unwrap())?;
                if !args.is_empty() {
                    f.write_str("(")?;
                    for (i, v) in args.iter().enumerate() {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        v.fmt(f)?;
                    }
                    f.write_str(")")?;
                }
                Ok(())
            }
            Self::Record(name, fields, _) => {
                write!(f, "{} {{ ", name.rsplit("::").next().unwrap())?;
                for (i, (key, value)) in fields.iter().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{key}: {value}")?;
                }
                f.write_str(" }")
            }
        }
    }
}

fn overflow(span: Span) -> Diagnostic {
    Diagnostic::new("SHK-R001", span, "integer overflow")
}

impl Value {
    // Iterative Shiki code can construct arbitrarily deep values. Bound recursive
    // equality, formatting and drop independently of the function call stack.
    pub fn depth<'a>(children: impl Iterator<Item = &'a Value>, span: Span) -> Fallible<usize> {
        let depth = 1 + children
            .map(|v| match v {
                Self::Lit(_) | Self::NamedFn(_) => 0,
                Self::Array(_, d) | Self::Closure(_, _, d) | Self::Iterator(_, d) => *d,
                Self::Record(_, _, d) | Self::Variant(_, _, d) => *d,
            })
            .max()
            .unwrap_or(0);
        if depth > 512 {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "value depth limit exceeded",
            ));
        }
        Ok(depth)
    }

    pub fn array(items: Vec<Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(items.iter(), span)?;
        Ok(Self::Array(items.into(), depth))
    }

    pub fn integer(&self) -> i64 {
        let Self::Lit(Literal::Int(n)) = self else {
            unreachable!("checked Int")
        };
        *n
    }

    pub fn at(&self, i: i64, span: Span) -> Fallible<&Value> {
        let Self::Array(xs, _) = self else {
            unreachable!("checked array")
        };
        usize::try_from(i)
            .ok()
            .and_then(|i| xs.get(i))
            .ok_or_else(|| {
                Diagnostic::new(
                    "SHK-R007",
                    span,
                    format!("index {i} out of bounds for length {}", xs.len()),
                )
            })
    }

    pub fn variant(tag: &str, args: Vec<Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(args.iter(), span)?;
        Ok(Self::Variant(tag.into(), args.into(), depth))
    }

    pub fn record(name: &str, fields: BTreeMap<String, Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(fields.values(), span)?;
        Ok(Self::Record(name.into(), fields.into(), depth))
    }

    pub fn truth(&self) -> bool {
        let Self::Lit(Literal::Bool(b)) = self else {
            unreachable!("checked condition")
        };
        *b
    }

    pub fn unary(self, op: &str, span: Span) -> Fallible<Value> {
        use Literal::*;
        Ok(Self::Lit(match (op, self) {
            ("-", Self::Lit(Int(n))) => Int(n.checked_neg().ok_or_else(|| overflow(span))?),
            ("-", Self::Lit(Float(n))) => Float(-n),
            ("!", Self::Lit(Bool(b))) => Bool(!b),
            _ => unreachable!("checked unary operator"),
        }))
    }

    pub fn binary(self, op: &str, other: Value, span: Span) -> Fallible<Value> {
        use Literal::*;
        use Value::Lit;
        if op == "==" || op == "!=" {
            return Ok(Lit(Bool((self == other) == (op == "=="))));
        }
        if matches!(op, "<" | "<=" | ">" | ">=") {
            let order = match (self, other) {
                (Lit(Int(a)), Lit(Int(b))) => a.partial_cmp(&b),
                (Lit(Float(a)), Lit(Float(b))) => a.partial_cmp(&b),
                (Lit(Char(a)), Lit(Char(b))) => a.partial_cmp(&b),
                (Lit(String(a)), Lit(String(b))) => a.partial_cmp(&b),
                _ => unreachable!("checked comparison"),
            };
            return Ok(Lit(Bool(order.is_some_and(|o| match op {
                "<" => o.is_lt(),
                "<=" => o.is_le(),
                ">" => o.is_gt(),
                _ => o.is_ge(),
            }))));
        }
        Ok(Lit(match (self, other) {
            (Lit(Int(a)), Lit(Int(b))) => {
                let result = match op {
                    "/" | "%" if b == 0 => {
                        return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                    }
                    "+" => a.checked_add(b),
                    "-" => a.checked_sub(b),
                    "*" => a.checked_mul(b),
                    "/" => a.checked_div(b),
                    "%" => a.checked_rem(b),
                    "&" => Some(a & b),
                    "|" => Some(a | b),
                    "^" => Some(a ^ b),
                    "<<" => u32::try_from(b).ok().and_then(|n| a.checked_shl(n)),
                    ">>" => u32::try_from(b).ok().and_then(|n| a.checked_shr(n)),
                    _ => unreachable!("checked integer operator"),
                };
                Int(result.ok_or_else(|| overflow(span))?)
            }
            (Lit(Float(a)), Lit(Float(b))) => Float(match op {
                "+" => a + b,
                "-" => a - b,
                "*" => a * b,
                "/" => a / b,
                "%" => a % b,
                _ => unreachable!("checked float operator"),
            }),
            _ => unreachable!("checked binary operator"),
        }))
    }
}
