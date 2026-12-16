//! The value of an `Atomic`: one sequentially consistent word holding an
//! `Int`, a `Bool` or the exact bits of an `F64` (including the sign of
//! zero). The interpreter and the cooperative runtime of AOT programs
//! share it (ADR 0186).
use crate::value::Value;
use shiki_syntax::Literal;

pub(crate) struct Atomic {
    word: std::sync::atomic::AtomicI64,
    kind: AtomicKind,
}

enum AtomicKind {
    Int,
    Bool,
    Float,
}

fn atomic_bits(value: &Value) -> i64 {
    match value {
        Value::Lit(Literal::Int(n)) => *n,
        Value::Lit(Literal::Bool(b)) => i64::from(*b),
        Value::Lit(Literal::Float(x)) => x.to_bits() as i64,
        _ => unreachable!("checked atomic value"),
    }
}

impl Atomic {
    pub(crate) fn new(value: &Value) -> Self {
        let kind = match value {
            Value::Lit(Literal::Int(_)) => AtomicKind::Int,
            Value::Lit(Literal::Bool(_)) => AtomicKind::Bool,
            Value::Lit(Literal::Float(_)) => AtomicKind::Float,
            _ => unreachable!("checked atomic value"),
        };
        Self {
            word: std::sync::atomic::AtomicI64::new(atomic_bits(value)),
            kind,
        }
    }

    pub(crate) fn load(&self) -> Value {
        let n = self.word.load(std::sync::atomic::Ordering::SeqCst);
        Value::Lit(match self.kind {
            AtomicKind::Int => Literal::Int(n),
            AtomicKind::Bool => Literal::Bool(n != 0),
            AtomicKind::Float => Literal::Float(f64::from_bits(n as u64)),
        })
    }

    pub(crate) fn store(&self, value: &Value) {
        self.word
            .store(atomic_bits(value), std::sync::atomic::Ordering::SeqCst);
    }

    /// The prior value, or an error that leaves the word unchanged.
    pub(crate) fn fetch_add(&self, delta: i64) -> Result<i64, &'static str> {
        use std::sync::atomic::Ordering::SeqCst;
        // A compare-and-swap loop: `fetch_update` is deprecated on newer
        // toolchains and its replacement is missing on older ones.
        let mut prior = self.word.load(SeqCst);
        loop {
            let next = prior.checked_add(delta).ok_or("atomic integer overflow")?;
            match self.word.compare_exchange_weak(prior, next, SeqCst, SeqCst) {
                Ok(_) => return Ok(prior),
                Err(seen) => prior = seen,
            }
        }
    }

    /// Compare the exact bits, so `0.0` differs from `-0.0` and a NaN
    /// matches the same NaN.
    pub(crate) fn compare_exchange(&self, current: &Value, next: &Value) -> bool {
        use std::sync::atomic::Ordering::SeqCst;
        self.word
            .compare_exchange(atomic_bits(current), atomic_bits(next), SeqCst, SeqCst)
            .is_ok()
    }
}
