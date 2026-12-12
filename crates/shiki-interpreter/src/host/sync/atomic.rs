use super::Value;
use shiki_syntax::Literal;
use std::sync::atomic::AtomicI64;

// A single sequentially consistent word suffices for all supported payloads.
// Keep the exact floating-point bits (including the sign of zero) for CAS.
pub(super) struct Atomic {
    pub word: AtomicI64,
    kind: Kind,
}

enum Kind {
    Int,
    Bool,
    Float,
}

pub(super) fn bits(value: &Value) -> i64 {
    match value {
        Value::Lit(Literal::Int(n)) => *n,
        Value::Lit(Literal::Bool(b)) => i64::from(*b),
        Value::Lit(Literal::Float(x)) => x.to_bits() as i64,
        _ => unreachable!("checked atomic value"),
    }
}

impl Atomic {
    pub(super) fn new(value: &Value) -> Self {
        let kind = match value {
            Value::Lit(Literal::Int(_)) => Kind::Int,
            Value::Lit(Literal::Bool(_)) => Kind::Bool,
            Value::Lit(Literal::Float(_)) => Kind::Float,
            _ => unreachable!("checked atomic value"),
        };
        Self {
            word: AtomicI64::new(bits(value)),
            kind,
        }
    }
    pub(super) fn load(&self) -> Value {
        let n = self.word.load(std::sync::atomic::Ordering::SeqCst);
        Value::Lit(match self.kind {
            Kind::Int => Literal::Int(n),
            Kind::Bool => Literal::Bool(n != 0),
            Kind::Float => Literal::Float(f64::from_bits(n as u64)),
        })
    }
}
