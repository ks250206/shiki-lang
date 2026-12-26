//! The part of the interpreter's value model that the shared codecs use.
//! `lib.rs` re-exports `array` and `bytes` under the names they import.
use shiki_syntax::{Fallible, Literal, Span};

// The last fields hold the nesting depth in the interpreter.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub enum Value {
    Lit(Literal),
    Array(array::Buffer, usize),
    Variant(&'static str, Vec<Value>, usize),
    // Values that no packet holds, for the operators next to the functions.
    Record(String, std::sync::Arc<Fields>, usize),
    /// Differentiated numbers never cross the provider boundary.
    Tracked(std::convert::Infallible, ()),
}

impl Value {
    pub fn array(items: Vec<Value>, _: Span) -> Fallible<Self> {
        Ok(Self::Array(array::Buffer::List(items), 1))
    }
    pub fn variant(tag: &'static str, items: Vec<Value>, _: Span) -> Fallible<Self> {
        Ok(Self::Variant(tag, items, 1))
    }
    pub fn wrap(tag: &'static str, value: Value, span: Span) -> Fallible<Self> {
        Self::variant(tag, vec![value], span)
    }
    pub fn packed_floats(items: Vec<f64>) -> Self {
        let words = items.into_iter().map(f64::to_bits).collect();
        Self::Array(array::Buffer::packed(array::Kind::Float, words), 1)
    }
    pub fn packed_ints(items: Vec<i64>) -> Self {
        let words = items.into_iter().map(|n| n as u64).collect();
        Self::Array(array::Buffer::packed(array::Kind::Int, words), 1)
    }
    pub fn packed_bytes(data: &[u8]) -> Self {
        bytes::dense(data.to_vec())
    }
    // `decode` has checked the types.
    pub fn integer(&self) -> i64 {
        let Self::Lit(Literal::Int(n)) = self else {
            unreachable!("checked Int")
        };
        *n
    }
    pub fn float(&self) -> Option<f64> {
        let Self::Lit(Literal::Float(x)) = self else {
            return None;
        };
        Some(*x)
    }
    pub fn truth(&self) -> bool {
        matches!(self, Self::Lit(Literal::Bool(true)))
    }
    // Operators on records stay in the interpreter and in Core.
    #[allow(dead_code)]
    pub fn binary(self, _: &str, _: Self, _: Span) -> Fallible<Self> {
        unreachable!("no operators in a packet")
    }
    #[allow(dead_code)]
    pub fn compare(&self, _: &str, _: &Self, _: Span) -> Fallible<bool> {
        unreachable!("no operators in a packet")
    }
}

pub mod array {
    use super::{Literal, Value};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Kind {
        Int,
        Float,
        Bool,
    }
    #[derive(Clone, Debug)]
    pub struct Packed {
        pub kind: Kind,
        pub data: Vec<u64>,
    }
    #[derive(Clone, Debug)]
    pub struct Dense(pub(super) Vec<u8>);
    impl Dense {
        pub fn bytes(&self) -> &[u8] {
            &self.0
        }
    }
    #[derive(Clone, Debug)]
    pub enum Buffer {
        Packed(Packed),
        Bytes(Dense),
        List(Vec<Value>),
    }
    impl std::ops::Deref for Buffer {
        type Target = [Value];
        fn deref(&self) -> &[Value] {
            let Self::List(items) = self else {
                unreachable!("an array of arrays is a list")
            };
            items
        }
    }
    impl Buffer {
        pub fn packed(kind: Kind, data: Vec<u64>) -> Self {
            Self::Packed(Packed { kind, data })
        }
        pub fn len(&self) -> usize {
            match self {
                Self::Packed(p) => p.data.len(),
                Self::Bytes(d) => d.0.len(),
                Self::List(items) => items.len(),
            }
        }
        pub fn is_empty(&self) -> bool {
            self.len() == 0
        }
        pub fn item(&self, i: usize) -> Value {
            Value::Lit(match self {
                Self::List(items) => return items[i].clone(),
                Self::Bytes(d) => Literal::Int(d.0[i].into()),
                Self::Packed(p) => match p.kind {
                    Kind::Int => Literal::Int(p.data[i] as i64),
                    Kind::Float => Literal::Float(f64::from_bits(p.data[i])),
                    Kind::Bool => Literal::Bool(p.data[i] != 0),
                },
            })
        }
        pub fn iter(&self) -> impl Iterator<Item = Value> {
            (0..self.len()).map(|i| self.item(i))
        }
    }
}

pub mod autodiff {
    pub fn unsupported() {
        unreachable!("no differentiated values")
    }
}

pub mod bytes {
    use super::{Value, array};
    pub fn dense(data: Vec<u8>) -> Value {
        Value::Array(array::Buffer::Bytes(array::Dense(data)), 1)
    }
}

/// The fields of an exact number, which is a record in the interpreter.
#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct Fields(std::collections::BTreeMap<String, Value>);
#[allow(dead_code)]
impl Fields {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name)
    }
}
#[allow(dead_code)]
pub fn exact_kind(_: &str) -> Option<&'static str> {
    None
}
impl From<std::collections::BTreeMap<String, Value>> for Fields {
    fn from(fields: std::collections::BTreeMap<String, Value>) -> Self {
        Self(fields)
    }
}
