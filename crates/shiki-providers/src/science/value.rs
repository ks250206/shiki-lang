//! The part of the interpreter's value model that the shared codecs use.
//! `lib.rs` re-exports `array` and `bytes` under the names they import.
use shiki_syntax::{Fallible, Literal, Span, TUPLE};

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

/// Append one value. Dense bytes become a counted run of octets.
pub fn encode(value: &Value, out: &mut Vec<u8>) {
    match value {
        Value::Tracked(never, ()) => match *never {},
        Value::Lit(literal) => match literal {
            Literal::Int(n) => out.extend(n.to_le_bytes()),
            Literal::Float(x) => out.extend(x.to_bits().to_le_bytes()),
            Literal::Bool(b) => out.push((*b).into()),
            Literal::Unit => {}
            Literal::String(s) => {
                out.extend((s.len() as u64).to_le_bytes());
                out.extend(s.as_bytes());
            }
            _ => unreachable!("not a codec value"),
        },
        Value::Variant(tag, fields, _) => {
            // An option starts with whether it holds a value.
            if matches!(*tag, "Some" | "None") {
                out.push(u8::from(*tag == "Some"));
            }
            fields.iter().for_each(|f| encode(f, out));
        }
        Value::Record(..) => unreachable!("not a codec value"),
        Value::Array(items, _) => {
            out.extend((items.len() as u64).to_le_bytes());
            match items {
                array::Buffer::Bytes(d) => out.extend(d.bytes()),
                _ => items.iter().for_each(|x| encode(&x, out)),
            }
        }
    }
}

struct Reader<'a> {
    types: &'a [u8],
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.data.split_at_checked(n)?;
        self.data = tail;
        Some(head)
    }
    fn word(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }
    fn octets(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(self.word()?).ok()?;
        self.take(n)
    }
    fn words(&mut self, kind: array::Kind, n: usize) -> Option<Value> {
        let raw = self.take(n.checked_mul(8)?)?;
        let words = raw
            .as_chunks::<8>()
            .0
            .iter()
            .map(|w| u64::from_le_bytes(*w));
        Some(Value::Array(
            array::Buffer::packed(kind, words.collect()),
            1,
        ))
    }
    fn value(&mut self) -> Option<Value> {
        let (&kind, rest) = self.types.split_first()?;
        self.types = rest;
        Some(Value::Lit(match kind {
            b'i' => Literal::Int(self.word()? as i64),
            b'f' => Literal::Float(f64::from_bits(self.word()?)),
            b'b' => Literal::Bool(*self.take(1)?.first()? != 0),
            b's' => Literal::String(str::from_utf8(self.octets()?).ok()?.into()),
            b'y' => {
                // A negative length counts words instead of octets: the
                // argument has a value outside 0..=255 to report.
                let n = self.word()? as i64;
                if n < 0 {
                    return self.words(array::Kind::Int, usize::try_from(-1 - n).ok()?);
                }
                return Some(bytes::dense(self.take(usize::try_from(n).ok()?)?.to_vec()));
            }
            b'(' => {
                let mut fields = Vec::new();
                while self.types.first() != Some(&b')') {
                    fields.push(self.value()?);
                }
                self.types = &self.types[1..];
                return Some(Value::Variant(TUPLE, fields, 1));
            }
            b'[' => {
                let n = usize::try_from(self.word()?).ok()?;
                let body = self.types;
                let list = match body {
                    [b'i', b']', ..] => self.words(array::Kind::Int, n)?,
                    [b'f', b']', ..] => self.words(array::Kind::Float, n)?,
                    _ => {
                        // Every element takes at least one byte.
                        if n > self.data.len() {
                            return None;
                        }
                        let mut items = Vec::with_capacity(n.min(1024));
                        for _ in 0..n {
                            self.types = body;
                            items.push(self.value()?);
                        }
                        Value::Array(array::Buffer::List(items), 1)
                    }
                };
                // Continue after the matching bracket, also for an empty list.
                let mut depth = 1;
                self.types = body;
                while depth > 0 {
                    let (&c, rest) = self.types.split_first()?;
                    depth += i32::from(c == b'[') - i32::from(c == b']');
                    self.types = rest;
                }
                return Some(list);
            }
            _ => return None,
        }))
    }
}

pub fn decode(types: &str, data: &[u8]) -> Option<Vec<Value>> {
    let mut reader = Reader {
        types: types.as_bytes(),
        data,
    };
    let mut out = Vec::new();
    while !reader.types.is_empty() {
        out.push(reader.value()?);
    }
    reader.data.is_empty().then_some(out)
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
