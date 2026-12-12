// Flat numeric arrays keep one machine word per element, including exact
// IEEE payloads. A generic codec/iterator that needs &[Value] may request a
// view. Reads, indexed writes, length, equality and iteration never need it.
use crate::value::Value;
use shiki_syntax::{Diagnostic, Fallible, Literal, Span};
use std::{
    ops::Deref,
    sync::{Arc, OnceLock},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Int,
    Float,
    Bool,
}

impl Kind {
    pub fn scalar(v: &Value) -> Option<(Self, u64)> {
        match v {
            Value::Lit(Literal::Int(x)) => Some((Self::Int, *x as u64)),
            Value::Lit(Literal::Float(x)) => Some((Self::Float, x.to_bits())),
            Value::Lit(Literal::Bool(x)) => Some((Self::Bool, u64::from(*x))),
            _ => None,
        }
    }
    pub fn value(self, word: u64) -> Value {
        Value::Lit(match self {
            Self::Int => Literal::Int(word as i64),
            Self::Float => Literal::Float(f64::from_bits(word)),
            Self::Bool => Literal::Bool(word != 0),
        })
    }
}

pub struct Packed {
    pub kind: Kind,
    pub data: Vec<u64>,
    view: OnceLock<Box<[Value]>>,
}

impl Clone for Packed {
    fn clone(&self) -> Self {
        Self {
            kind: self.kind,
            data: self.data.clone(),
            view: OnceLock::new(),
        }
    }
}

impl Packed {
    #[inline]
    pub fn write(xs: &mut Arc<Self>, index: usize, word: u64) {
        let values = Arc::make_mut(xs);
        if values.view.get().is_some() {
            values.view.take();
        }
        values.data[index] = word;
    }
}

#[derive(Clone)]
pub enum Buffer {
    Packed(Arc<Packed>),
    Values(Arc<[Value]>),
}

impl From<Vec<Value>> for Buffer {
    fn from(values: Vec<Value>) -> Self {
        // Tracked scalars in the autodiff tape must retain their node IDs.
        if let Some((kind, _)) = values.first().and_then(Kind::scalar)
            && let Some(data) = values
                .iter()
                .map(|v| {
                    let (k, word) = Kind::scalar(v)?;
                    (k == kind).then_some(word)
                })
                .collect::<Option<Vec<_>>>()
        {
            return Self::Packed(Arc::new(Packed {
                kind,
                data,
                view: OnceLock::new(),
            }));
        }
        Self::Values(values.into())
    }
}

impl Buffer {
    pub fn len(&self) -> usize {
        match self {
            Self::Packed(x) => x.data.len(),
            Self::Values(x) => x.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn item(&self, index: usize) -> Value {
        match self {
            Self::Packed(x) => x.kind.value(x.data[index]),
            Self::Values(x) => x[index].clone(),
        }
    }
    pub fn set(&mut self, index: usize, item: Value) {
        if let Self::Packed(xs) = self {
            if let Some((kind, word)) = Kind::scalar(&item)
                && kind == xs.kind
            {
                Packed::write(xs, index, word);
                return;
            }
            // A tracked float may be written into an ordinary F64 array.
            *self = Self::Values(self.to_vec().into());
        }
        let Self::Values(xs) = self else {
            unreachable!()
        };
        Arc::make_mut(xs)[index] = item;
    }
}

impl PartialEq for Buffer {
    fn eq(&self, other: &Self) -> bool {
        if let (Self::Packed(a), Self::Packed(b)) = (self, other)
            && a.kind == b.kind
        {
            return if a.kind == Kind::Float {
                a.data.len() == b.data.len()
                    && a.data
                        .iter()
                        .zip(&b.data)
                        .all(|(&x, &y)| f64::from_bits(x) == f64::from_bits(y))
            } else {
                a.data == b.data
            };
        }
        **self == **other
    }
}

impl Deref for Buffer {
    type Target = [Value];
    fn deref(&self) -> &Self::Target {
        match self {
            Self::Values(xs) => xs,
            Self::Packed(xs) => xs
                .view
                .get_or_init(|| xs.data.iter().map(|&w| xs.kind.value(w)).collect()),
        }
    }
}

#[inline]
pub fn offset(i: i64, len: usize, span: Span) -> Fallible<usize> {
    usize::try_from(i).ok().filter(|&j| j < len).ok_or_else(|| {
        Diagnostic::new(
            "SHK-R007",
            span,
            format!("index {i} out of bounds for length {len}"),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_writes_reuse_storage_and_shared_writes_detach_once() {
        for kind in [Kind::Int, Kind::Float] {
            let mut a = Buffer::from((0..32).map(|i| kind.value(i)).collect::<Vec<_>>());
            fn ptr(x: &Buffer) -> *const u64 {
                let Buffer::Packed(p) = x else {
                    panic!("unpacked")
                };
                p.data.as_ptr()
            }
            let before = ptr(&a);
            a.set(0, kind.value(10));
            assert_eq!(ptr(&a), before);
            assert!(a[0] == kind.value(10)); // initialize a generic view
            a.set(0, kind.value(11));
            assert!(a[0] == kind.value(11));
            let snapshot = a.clone();
            assert_eq!(ptr(&snapshot), before);
            a.set(0, kind.value(12));
            let detached = ptr(&a);
            assert_ne!(detached, before);
            a.set(0, kind.value(13));
            assert_eq!(ptr(&a), detached);
            assert!(snapshot.item(0) == kind.value(11));
            assert!(a.item(0) == kind.value(13));
            let Buffer::Packed(p) = a else { unreachable!() };
            assert!(p.view.get().is_none());
        }
    }
}
