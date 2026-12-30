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
    Char,
}

impl Kind {
    pub fn scalar(v: &Value) -> Option<(Self, u64)> {
        match v {
            Value::Lit(Literal::Int(x)) => Some((Self::Int, *x as u64)),
            Value::Lit(Literal::Float(x)) => Some((Self::Float, x.to_bits())),
            Value::Lit(Literal::Bool(x)) => Some((Self::Bool, u64::from(*x))),
            Value::Lit(Literal::Char(c)) => Some((Self::Char, u64::from(*c as u32))),
            _ => None,
        }
    }
    pub fn value(self, word: u64) -> Value {
        Value::Lit(match self {
            Self::Int => Literal::Int(word as i64),
            Self::Float => Literal::Float(f64::from_bits(word)),
            Self::Bool => Literal::Bool(word != 0),
            Self::Char => Literal::Char(char::from_u32(word as u32).expect("packed char")),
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
    pub fn empty(kind: Kind) -> Self {
        Self {
            kind,
            data: Vec::new(),
            view: OnceLock::new(),
        }
    }

    #[inline]
    pub fn write(xs: &mut Arc<Self>, index: usize, word: u64) {
        let values = Arc::make_mut(xs);
        if values.view.get().is_some() {
            values.view.take();
        }
        values.data[index] = word;
    }

    #[inline]
    pub fn push_word(&mut self, word: u64) {
        if self.view.get().is_some() {
            self.view.take();
        }
        self.data.push(word);
    }

    #[inline]
    pub fn words_mut(xs: &mut Arc<Self>) -> &mut [u64] {
        let values = Arc::make_mut(xs);
        if values.view.get().is_some() {
            values.view.take();
        }
        &mut values.data
    }
}

/// Width-specific buffers stay separate from the one-word VM registers.
/// In particular a pair must never be read as two independent elements.
#[derive(Clone, PartialEq)]
pub enum Lanes {
    F32(Vec<f32>),
    Complex(Vec<[f64; 2]>),
}

pub struct Dense {
    pub lanes: Lanes,
    view: OnceLock<Box<[Value]>>,
}
impl Clone for Dense {
    fn clone(&self) -> Self {
        Self::new(self.lanes.clone())
    }
}
impl Dense {
    fn new(lanes: Lanes) -> Self {
        Self {
            lanes,
            view: OnceLock::new(),
        }
    }
    pub fn len(&self) -> usize {
        match &self.lanes {
            Lanes::F32(v) => v.len(),
            Lanes::Complex(v) => v.len(),
        }
    }
    pub fn charge(&self) -> usize {
        match self.lanes {
            Lanes::F32(_) => 8,
            Lanes::Complex(_) => 16,
        }
    }
    fn pair(v: &Value) -> Option<[f64; 2]> {
        if let Value::Data(d) = v
            && d.spec == shiki_syntax::Numeric::Complex(None)
            && d.nodes.is_none()
        {
            Some([d.values[0], d.values[1]])
        } else {
            None
        }
    }
    fn first(v: &Value, capacity: usize) -> Option<Self> {
        let lanes = if matches!(v, Value::Lit(Literal::Narrow(shiki_syntax::Dtype::F32, _))) {
            Lanes::F32(Vec::with_capacity(capacity))
        } else {
            Self::pair(v)?;
            Lanes::Complex(Vec::with_capacity(capacity))
        };
        Some(Self::new(lanes))
    }
    fn accepts(&self, v: &Value) -> bool {
        match self.lanes {
            Lanes::F32(_) => matches!(v, Value::Lit(Literal::Narrow(shiki_syntax::Dtype::F32, _))),
            Lanes::Complex(_) => Self::pair(v).is_some(),
        }
    }
    fn put(&mut self, i: usize, v: Option<&Value>, insert: bool) {
        fn write<T>(xs: &mut Vec<T>, i: usize, x: T, insert: bool) {
            if insert {
                xs.insert(i, x)
            } else {
                xs[i] = x;
            }
        }
        self.view.take();
        match &mut self.lanes {
            Lanes::F32(xs) => write(
                xs,
                i,
                match v {
                    Some(Value::Lit(Literal::Narrow(_, x))) => *x as f32,
                    None => 0.,
                    _ => unreachable!("checked F32"),
                },
                insert,
            ),
            Lanes::Complex(xs) => write(
                xs,
                i,
                v.map_or([0.; 2], |x| Self::pair(x).expect("checked complex")),
                insert,
            ),
        }
    }
    pub fn item(&self, i: usize) -> Value {
        match &self.lanes {
            Lanes::F32(v) => Value::Lit(Literal::Narrow(shiki_syntax::Dtype::F32, v[i] as f64)),
            Lanes::Complex(v) => {
                crate::science::tracked(shiki_syntax::Numeric::Complex(None), v[i].to_vec(), None)
            }
        }
    }
    pub fn slice(&self, range: std::ops::Range<usize>) -> Buffer {
        Buffer::dense(match &self.lanes {
            Lanes::F32(v) => Lanes::F32(v[range].to_vec()),
            Lanes::Complex(v) => Lanes::Complex(v[range].to_vec()),
        })
    }
}

/// `Array[Option[T]]` as the present values and a validity bitmap (ADR
/// 0329). `inner` holds every slot: a missing one keeps a placeholder (word
/// 0 in a packed buffer, `()` among values) that is never read. `valid` has
/// bit `i` set when slot `i` is present, and is `None` when every slot is,
/// so a column without missing values costs nothing beyond its values and
/// can share the storage of the `Array[T]` it was made from.
pub struct Nullable {
    pub inner: Buffer,
    pub valid: Option<Vec<u64>>,
    view: OnceLock<Box<[Value]>>,
}

impl Clone for Nullable {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            valid: self.valid.clone(),
            view: OnceLock::new(),
        }
    }
}

/// `Some(x)` as the evaluator builds it.
#[inline]
pub fn some(x: Value) -> Value {
    let depth = 1 + x.shallow_depth();
    Value::Variant(crate::value::Tag::from_static("Some"), Arc::new([x]), depth)
}

/// The payload of `Some(x)`, `Ok(None)` for `None`, or `Err` for any other
/// value, which a packed nullable buffer cannot hold.
#[inline]
pub fn option_payload(v: &Value) -> Result<Option<&Value>, ()> {
    match v {
        Value::Variant(tag, items, _) => match (tag.as_str(), &items[..]) {
            ("Some", [x]) => Ok(Some(x)),
            ("None", []) => Ok(None),
            _ => Err(()),
        },
        _ => Err(()),
    }
}

/// A validity bitmap of `len` bits, all set.
pub fn all_valid(len: usize) -> Vec<u64> {
    let mut bits = vec![u64::MAX; len.div_ceil(64)];
    if !len.is_multiple_of(64)
        && let Some(last) = bits.last_mut()
    {
        *last = (1u64 << (len % 64)) - 1;
    }
    bits
}

#[inline]
pub fn bit(bits: &[u64], i: usize) -> bool {
    (bits[i >> 6] >> (i & 63)) & 1 == 1
}

#[inline]
fn set_bit(bits: &mut Vec<u64>, i: usize, on: bool) {
    let w = i >> 6;
    if w >= bits.len() {
        bits.resize(w + 1, 0);
    }
    if on {
        bits[w] |= 1 << (i & 63);
    } else {
        bits[w] &= !(1 << (i & 63));
    }
}

/// Builds a validity bitmap one slot at a time, allocating only once a
/// slot is missing.
#[derive(Default)]
pub struct Validity {
    bits: Option<Vec<u64>>,
    len: usize,
}

impl Validity {
    #[inline]
    pub fn push(&mut self, present: bool) {
        match &mut self.bits {
            Some(bits) => set_bit(bits, self.len, present),
            None if present => {}
            None => {
                let mut bits = all_valid(self.len);
                set_bit(&mut bits, self.len, false);
                self.bits = Some(bits);
            }
        }
        self.len += 1;
    }
    pub fn finish(self) -> Option<Vec<u64>> {
        self.bits
    }
}

impl Nullable {
    #[inline]
    pub fn len(&self) -> usize {
        self.inner.len()
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
    #[inline]
    pub fn is_present(&self, i: usize) -> bool {
        self.valid.as_ref().is_none_or(|bits| bit(bits, i))
    }
    /// The payload of slot `i`, if present.
    #[inline]
    pub fn present(&self, i: usize) -> Option<Value> {
        self.is_present(i).then(|| self.inner.item(i))
    }
    #[inline]
    pub fn item(&self, i: usize) -> Value {
        match self.present(i) {
            Some(x) => some(x),
            None => Value::none(),
        }
    }
    pub fn null_count(&self) -> usize {
        match &self.valid {
            None => 0,
            Some(bits) => self.len() - bits.iter().map(|w| w.count_ones() as usize).sum::<usize>(),
        }
    }
    fn values(&self) -> Vec<Value> {
        (0..self.len()).map(|i| self.item(i)).collect()
    }
    /// Write `item` (`Some(x)` or `None`) into slot `index` (or append it
    /// when `index` is the length) without leaving the representation;
    /// gives the item back when `inner` cannot hold its payload.
    fn store(xs: &mut Arc<Self>, index: usize, item: Value) -> Result<(), Value> {
        let payload = match option_payload(&item) {
            Ok(p) => p.cloned(),
            Err(()) => return Err(item),
        };
        let fits = match (&xs.inner, &payload) {
            (Buffer::Nullable(_) | Buffer::Bytes(_), _) => false,
            (_, None) => true,
            (Buffer::Packed(p), Some(x)) => Kind::scalar(x).is_some_and(|(k, _)| k == p.kind),
            (Buffer::Dense(p), Some(x)) => p.accepts(x),
            (Buffer::Values(_), Some(_)) => true,
        };
        if !fits {
            return Err(item);
        }
        let n = Arc::make_mut(xs);
        n.view.take();
        let len = n.inner.len();
        let present = payload.is_some();
        if let Buffer::Dense(p) = &mut n.inner {
            Arc::make_mut(p).put(index, payload.as_ref(), index == len);
        } else {
            let x = match (&n.inner, payload) {
                (Buffer::Packed(p), None) => p.kind.value(0),
                (_, None) => Value::Lit(Literal::Unit),
                (_, Some(x)) => x,
            };
            if index == len {
                match &mut n.inner {
                    Buffer::Packed(p) => {
                        let word = Kind::scalar(&x).expect("checked word").1;
                        Arc::make_mut(p).push_word(word);
                    }
                    Buffer::Values(vs) => Arc::make_mut(vs).push(x),
                    Buffer::Nullable(_) | Buffer::Bytes(_) | Buffer::Dense(_) => {
                        unreachable!("checked inner")
                    }
                }
            } else {
                n.inner.replace(index, x);
            }
        }
        match (&mut n.valid, present) {
            (Some(bits), _) => set_bit(bits, index, present),
            (None, true) => {}
            (None, false) => {
                let mut bits = all_valid(n.inner.len());
                set_bit(&mut bits, index, false);
                n.valid = Some(bits);
            }
        }
        Ok(())
    }
}

#[derive(Clone)]
pub enum Buffer {
    Bytes(Arc<crate::bytes::Dense>),
    Packed(Arc<Packed>),
    Dense(Arc<Dense>),
    // A Vec, not a slice, so a uniquely owned array can grow in place.
    Values(Arc<Vec<Value>>),
    /// `Array[Option[T]]` as values and a validity bitmap (ADR 0329). Only
    /// the columnar kernels of `std.data` make one; every other operation
    /// reads it element by element or turns it into values first.
    Nullable(Arc<Nullable>),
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
        if let Some(buffer) = Self::try_dense(&values) {
            return buffer;
        }
        Self::Values(Arc::new(values))
    }
}

impl Buffer {
    pub fn dense(lanes: Lanes) -> Self {
        Self::Dense(Arc::new(Dense::new(lanes)))
    }
    fn try_dense(values: &[Value]) -> Option<Self> {
        let first = values.first()?;
        let nullable = option_payload(first).is_ok();
        let sample = if nullable {
            values
                .iter()
                .find_map(|x| option_payload(x).ok().flatten())?
        } else {
            first
        };
        let mut d = Dense::first(sample, values.len())?;
        let mut valid = Validity::default();
        for (i, x) in values.iter().enumerate() {
            let value = if nullable {
                option_payload(x).ok()?
            } else {
                Some(x)
            };
            if value.is_some_and(|x| !d.accepts(x)) {
                return None;
            }
            valid.push(value.is_some());
            d.put(i, value, true);
        }
        let buffer = Self::Dense(Arc::new(d));
        if nullable {
            Self::nullable(buffer, valid.finish())
        } else {
            Some(buffer)
        }
    }
    pub fn packed(kind: Kind, data: Vec<u64>) -> Self {
        if data.is_empty() {
            return Self::Values(Arc::new(Vec::new()));
        }
        Self::Packed(Arc::new(Packed {
            kind,
            data,
            view: OnceLock::new(),
        }))
    }
    /// `Array[Option[T]]` over `inner` with the validity bitmap `valid`
    /// (ADR 0329). An empty array is stored as values, like every other.
    /// Only packed words and boxed values can hold the placeholders for
    /// missing slots. Let the Shiki body box a second layer of options.
    pub fn nullable(inner: Buffer, valid: Option<Vec<u64>>) -> Option<Self> {
        if matches!(inner, Self::Bytes(_) | Self::Nullable(_)) {
            return None;
        }
        if inner.is_empty() {
            return Some(Self::Values(Arc::new(Vec::new())));
        }
        Some(Self::Nullable(Arc::new(Nullable {
            inner,
            valid,
            view: OnceLock::new(),
        })))
    }
    pub fn len(&self) -> usize {
        match self {
            Self::Bytes(x) => x.bytes().len(),
            Self::Dense(x) => x.len(),
            Self::Packed(x) => x.data.len(),
            Self::Values(x) => x.len(),
            Self::Nullable(x) => x.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn item(&self, index: usize) -> Value {
        match self {
            Self::Bytes(x) => Kind::Int.value(x.bytes()[index] as u64),
            Self::Dense(x) => x.item(index),
            Self::Packed(x) => x.kind.value(x.data[index]),
            Self::Values(x) => x[index].clone(),
            Self::Nullable(x) => x.item(index),
        }
    }
    /// Every item as a value, without caching a view.
    pub fn values_vec(&self) -> Vec<Value> {
        match self {
            Self::Bytes(x) => x.values(),
            Self::Packed(x) => x.data.iter().map(|&w| x.kind.value(w)).collect(),
            Self::Values(x) => x.to_vec(),
            Self::Dense(x) => (0..x.len()).map(|i| x.item(i)).collect(),
            Self::Nullable(x) => x.values(),
        }
    }
    // Mutating the compatibility Array[Int] permits all signed words.
    fn widen_bytes(&mut self) {
        if let Self::Bytes(x) = self {
            *self = Self::packed(Kind::Int, x.bytes().iter().map(|&b| u64::from(b)).collect());
        }
    }
    /// Materialize compatibility storage before an operation that mutates it.
    pub fn unpack_nullable(&mut self) {
        self.widen_bytes();
        if let Self::Nullable(x) = self {
            let values = match Arc::try_unwrap(std::mem::replace(
                x,
                Arc::new(Nullable {
                    inner: Self::Values(Arc::new(Vec::new())),
                    valid: None,
                    view: OnceLock::new(),
                }),
            )) {
                Ok(mut n) => match n.view.take() {
                    Some(view) => view.into_vec(),
                    None => n.values(),
                },
                Err(shared) => shared.values(),
            };
            *self = Self::Values(Arc::new(values));
        }
    }
    #[cfg(test)]
    pub fn set(&mut self, index: usize, item: Value) {
        self.replace(index, item);
    }
    pub fn replace(&mut self, index: usize, item: Value) -> Value {
        self.widen_bytes();
        if let Self::Dense(xs) = self {
            if xs.accepts(&item) {
                let old = xs.item(index);
                Arc::make_mut(xs).put(index, Some(&item), false);
                return old;
            }
            *self = Self::Values(Arc::new(self.values_vec()));
        }
        if let Self::Packed(xs) = self {
            let old = xs.kind.value(xs.data[index]);
            if let Some((kind, word)) = Kind::scalar(&item)
                && kind == xs.kind
            {
                Packed::write(xs, index, word);
                return old;
            }
            let mut values = self.values_vec();
            values[index] = item;
            *self = Self::Values(Arc::new(values));
            return old;
        }
        if let Self::Nullable(xs) = self {
            let old = xs.item(index);
            match Nullable::store(xs, index, item) {
                Ok(()) => return old,
                Err(item) => {
                    self.unpack_nullable();
                    let Self::Values(xs) = self else {
                        unreachable!()
                    };
                    Arc::make_mut(xs)[index] = item;
                    return old;
                }
            }
        }
        let Self::Values(xs) = self else {
            unreachable!()
        };
        std::mem::replace(&mut Arc::make_mut(xs)[index], item)
    }
}

impl Buffer {
    /// Append in place when this buffer is the only owner of its storage;
    /// otherwise the shared storage is copied once (copy on write).
    pub fn push(&mut self, item: Value) {
        self.push_with_capacity(item, 0);
    }

    pub fn push_with_capacity(&mut self, item: Value, cap: usize) {
        self.widen_bytes();
        match self {
            Self::Bytes(_) => unreachable!("widened"),
            Self::Dense(xs) => {
                if xs.accepts(&item) {
                    let i = xs.len();
                    Arc::make_mut(xs).put(i, Some(&item), true);
                } else {
                    let mut v = self.values_vec();
                    v.push(item);
                    *self = Self::Values(Arc::new(v));
                }
            }
            Self::Packed(xs) => {
                if let Some((kind, word)) = Kind::scalar(&item)
                    && kind == xs.kind
                {
                    let packed = Arc::make_mut(xs);
                    packed.view.take();
                    packed.data.push(word);
                    return;
                }
                let mut values = self.values_vec();
                values.push(item);
                *self = Self::Values(Arc::new(values));
            }
            Self::Nullable(xs) => {
                let len = xs.len();
                if let Err(item) = Nullable::store(xs, len, item) {
                    self.unpack_nullable();
                    let Self::Values(xs) = self else {
                        unreachable!()
                    };
                    Arc::make_mut(xs).push(item);
                }
            }
            // An empty array has no element kind yet: the first item decides.
            // It can have room for more, from `Array.with_capacity`.
            Self::Values(xs) if xs.is_empty() => {
                let cap = cap.max(xs.capacity());
                if let Some((kind, word)) = Kind::scalar(&item) {
                    let mut data = Vec::with_capacity(cap.max(1));
                    data.push(word);
                    *self = Self::Packed(Arc::new(Packed {
                        kind,
                        data,
                        view: OnceLock::new(),
                    }));
                } else if let Some(d) = Self::try_dense(std::slice::from_ref(&item)) {
                    *self = d;
                } else {
                    let mut values = Vec::with_capacity(cap.max(1));
                    values.push(item);
                    *self = Self::Values(Arc::new(values));
                }
            }
            Self::Values(xs) => {
                let retry = option_payload(&item)
                    .ok()
                    .flatten()
                    .is_some_and(|v| Dense::first(v, 0).is_some())
                    && xs
                        .first()
                        .is_some_and(|v| matches!(option_payload(v), Ok(None)));
                Arc::make_mut(xs).push(item);
                if retry && let Some(d) = Self::try_dense(xs) {
                    *self = d;
                }
            }
        }
    }

    /// Apply an index rearrangement to the storage, in place when uniquely
    /// owned (ADR 0105, 0115). `f` sees packed words or values alike.
    fn rearrange(&mut self, f: impl FnOnce(&mut dyn Rearrange)) {
        self.unpack_nullable();
        match self {
            Self::Dense(xs) => {
                let d = Arc::make_mut(xs);
                d.view.take();
                match &mut d.lanes {
                    Lanes::F32(v) => f(v),
                    Lanes::Complex(v) => f(v),
                }
            }
            Self::Packed(xs) => {
                let packed = Arc::make_mut(xs);
                packed.view.take();
                f(&mut packed.data);
            }
            Self::Values(xs) => {
                let values: &mut Vec<Value> = Arc::make_mut(xs);
                f(values);
            }
            Self::Bytes(_) => unreachable!("unpacked"),
            Self::Nullable(_) => unreachable!("unpacked"),
        }
    }

    /// Swap two in-bounds items.
    pub fn swap(&mut self, i: usize, j: usize) {
        self.rearrange(|xs| xs.swap_items(i, j));
    }

    /// Rotate in place: the item at `k` (left) moves to the front.
    pub fn rotate(&mut self, k: usize, left: bool) {
        self.rearrange(|xs| xs.rotate_items(k, left));
    }

    /// Remove and return the item at an in-bounds `index`.
    pub fn remove(&mut self, index: usize) -> Value {
        let item = self.item(index);
        self.rearrange(|xs| xs.remove_item(index));
        if self.is_empty() {
            *self = Self::Values(Arc::new(Vec::new()));
        }
        item
    }

    /// Insert before `index` (at most the length).
    pub fn insert(&mut self, index: usize, item: Value) {
        if let Self::Dense(xs) = self
            && xs.accepts(&item)
        {
            Arc::make_mut(xs).put(index, Some(&item), true);
            return;
        }
        if let Self::Packed(xs) = self
            && let Some((kind, word)) = Kind::scalar(&item)
            && kind == xs.kind
        {
            let packed = Arc::make_mut(xs);
            packed.view.take();
            packed.data.insert(index, word);
            return;
        }
        if self.is_empty() {
            *self = Self::from(vec![item]);
            return;
        }
        let mut values = match std::mem::replace(self, Self::Values(Arc::new(Vec::new()))) {
            Self::Values(xs) => Arc::unwrap_or_clone(xs),
            packed => packed.values_vec(),
        };
        values.insert(index, item);
        *self = Self::Values(Arc::new(values));
    }

    /// Keep the first `len` items, copying only shared storage.
    pub fn truncate(&mut self, len: usize) {
        match self {
            Self::Packed(xs) => {
                let packed = Arc::make_mut(xs);
                packed.view.take();
                packed.data.truncate(len);
            }
            Self::Dense(xs) => {
                let d = Arc::make_mut(xs);
                d.view.take();
                match &mut d.lanes {
                    Lanes::F32(v) => v.truncate(len),
                    Lanes::Complex(v) => v.truncate(len),
                }
            }
            Self::Values(xs) => Arc::make_mut(xs).truncate(len),
            Self::Bytes(x) => *x = Arc::new(x.slice(0, len.min(x.bytes().len()))),
            Self::Nullable(_) if len == 0 => *self = Self::Values(Arc::new(Vec::new())),
            Self::Nullable(xs) if len >= xs.len() => {}
            Self::Nullable(xs) => {
                let n = Arc::make_mut(xs);
                n.view.take();
                n.inner.truncate(len);
                if let Some(bits) = &mut n.valid {
                    bits.truncate(len.div_ceil(64));
                    if !len.is_multiple_of(64)
                        && let Some(last) = bits.last_mut()
                    {
                        *last &= (1u64 << (len % 64)) - 1;
                    }
                }
            }
        }
    }

    /// Join `parts` in order: add up the lengths, then allocate the result
    /// once (ADR 0359). A first part with one owner grows in place, so
    /// `xs = xs.concat(a).concat(b)` in a loop stays amortized O(1) per item.
    pub fn join(mut parts: Vec<Buffer>) -> Buffer {
        if parts.iter().any(|p| !p.is_empty()) {
            parts.retain(|p| !p.is_empty());
        }
        let total = parts.iter().map(Buffer::len).sum::<usize>();
        let mut parts = parts.into_iter();
        let Some(mut out) = parts.next() else {
            return Self::Values(Arc::new(Vec::new()));
        };
        let rest = parts.as_slice();
        if rest.is_empty() {
            return out;
        }
        if rest.iter().all(|p| out.extends(p)) {
            out.reserve(total);
            for part in rest {
                out.extend(part);
            }
            return out;
        }
        let word = |p: &Buffer| match p {
            Self::Bytes(_) => true,
            Self::Packed(x) => x.kind == Kind::Int,
            _ => false,
        };
        if word(&out) && rest.iter().all(word) {
            let mut data = Vec::with_capacity(total);
            for part in std::iter::once(&out).chain(rest) {
                match part {
                    Self::Bytes(x) => data.extend(x.bytes().iter().map(|&b| u64::from(b))),
                    Self::Packed(x) => data.extend_from_slice(&x.data),
                    _ => unreachable!("checked words"),
                }
            }
            return Self::packed(Kind::Int, data);
        }
        // Parts in different layouts share only the boxed one.
        let mut values = Self::Values(Arc::new(Vec::with_capacity(total)));
        for part in std::iter::once(&out).chain(rest) {
            values.append_values(part);
        }
        values
    }

    /// Append to boxed values; `false` for another layout.
    fn append_values(&mut self, other: &Buffer) -> bool {
        let Self::Values(xs) = self else {
            return false;
        };
        let dst = Arc::make_mut(xs);
        match other {
            Self::Dense(ys) => dst.extend((0..ys.len()).map(|i| ys.item(i))),
            Self::Values(ys) => dst.extend(ys.iter().cloned()),
            Self::Packed(ys) => {
                dst.reserve(ys.data.len());
                dst.extend(ys.data.iter().map(|&w| ys.kind.value(w)));
            }
            Self::Bytes(ys) => dst.extend(ys.values()),
            Self::Nullable(ys) => {
                dst.reserve(ys.len());
                dst.extend((0..ys.len()).map(|i| ys.item(i)));
            }
        }
        true
    }

    /// Whether `extend(other)` keeps this layout.
    fn extends(&self, other: &Buffer) -> bool {
        match (self, other) {
            (Self::Dense(a), Self::Dense(b)) => {
                std::mem::discriminant(&a.lanes) == std::mem::discriminant(&b.lanes)
            }
            (Self::Packed(a), Self::Packed(b)) => a.kind == b.kind,
            // Octets widen to words, and an array of words stays one.
            (Self::Packed(a), Self::Bytes(_)) => a.kind == Kind::Int,
            // Boxed values take every layout.
            (Self::Values(_), _) => true,
            (Self::Nullable(a), Self::Nullable(b)) => a.inner.extends(&b.inner),
            _ => false,
        }
    }

    /// Own storage for `total` items, with at most one allocation of it.
    fn reserve(&mut self, total: usize) {
        fn room<T: Clone>(xs: &mut Vec<T>, total: usize) {
            xs.reserve(total - xs.len());
        }
        fn copy<T: Clone>(xs: &[T], total: usize) -> Vec<T> {
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(xs);
            out
        }
        match self {
            Self::Dense(xs) => match Arc::get_mut(xs) {
                Some(d) => match &mut d.lanes {
                    Lanes::F32(v) => room(v, total),
                    Lanes::Complex(v) => room(v, total),
                },
                None => {
                    let lanes = match &xs.lanes {
                        Lanes::F32(v) => Lanes::F32(copy(v, total)),
                        Lanes::Complex(v) => Lanes::Complex(copy(v, total)),
                    };
                    *self = Self::dense(lanes);
                }
            },
            Self::Packed(xs) => match Arc::get_mut(xs) {
                Some(p) => room(&mut p.data, total),
                None => *self = Self::packed(xs.kind, copy(&xs.data, total)),
            },
            Self::Values(xs) => match Arc::get_mut(xs) {
                Some(v) => room(v, total),
                None => *self = Self::Values(Arc::new(copy(xs, total))),
            },
            Self::Nullable(xs) => {
                if Arc::get_mut(xs).is_none() {
                    let (mut inner, valid) = (xs.inner.clone(), xs.valid.clone());
                    inner.reserve(total);
                    *xs = Arc::new(Nullable {
                        inner,
                        valid,
                        view: OnceLock::new(),
                    });
                } else if let Some(n) = Arc::get_mut(xs) {
                    n.inner.reserve(total);
                }
            }
            Self::Bytes(_) => {}
        }
    }

    /// Append every item of `other`, in place when uniquely owned.
    pub fn extend(&mut self, other: &Buffer) {
        if other.is_empty() {
            return;
        }
        if self.is_empty() {
            *self = other.clone();
            return;
        }
        // A growing `Array[Int]` is stored as words, whatever it began as.
        self.widen_bytes();
        if let (Self::Dense(xs), Self::Dense(ys)) = (&mut *self, other) {
            let d = Arc::make_mut(xs);
            d.view.take();
            match (&mut d.lanes, &ys.lanes) {
                (Lanes::F32(a), Lanes::F32(b)) => {
                    a.extend_from_slice(b);
                    return;
                }
                (Lanes::Complex(a), Lanes::Complex(b)) => {
                    a.extend_from_slice(b);
                    return;
                }
                _ => {}
            }
        }
        if let (Self::Packed(xs), Self::Packed(ys)) = (&mut *self, other)
            && xs.kind == ys.kind
        {
            let packed = Arc::make_mut(xs);
            packed.view.take();
            packed.data.extend_from_slice(&ys.data);
            return;
        }
        if let (Self::Packed(xs), Self::Bytes(ys)) = (&mut *self, other)
            && xs.kind == Kind::Int
        {
            let packed = Arc::make_mut(xs);
            packed.view.take();
            packed.data.extend(ys.bytes().iter().map(|&b| u64::from(b)));
            return;
        }
        if let (Self::Nullable(xs), Self::Nullable(ys)) = (&mut *self, other)
            && match (&xs.inner, &ys.inner) {
                (Self::Dense(a), Self::Dense(b)) => {
                    std::mem::discriminant(&a.lanes) == std::mem::discriminant(&b.lanes)
                }
                (Self::Packed(a), Self::Packed(b)) => a.kind == b.kind,
                (Self::Values(_), Self::Values(_)) => true,
                _ => false,
            }
        {
            let n = Arc::make_mut(xs);
            n.view.take();
            let before = n.inner.len();
            n.inner.extend(&ys.inner);
            if n.valid.is_some() || ys.valid.is_some() {
                let bits = n.valid.get_or_insert_with(|| all_valid(before));
                for i in 0..ys.len() {
                    set_bit(bits, before + i, ys.is_present(i));
                }
            }
            return;
        }
        self.unpack_nullable();
        if self.append_values(other) {
            return;
        }
        let mut values = Vec::with_capacity(self.len() + other.len());
        values.extend(self.values_vec());
        values.extend(other.values_vec());
        *self = Self::from(values);
    }
}

/// Rearrangements shared by packed words and boxed values.
trait Rearrange {
    fn swap_items(&mut self, i: usize, j: usize);
    fn rotate_items(&mut self, k: usize, left: bool);
    fn remove_item(&mut self, index: usize);
}

impl<T> Rearrange for Vec<T> {
    fn swap_items(&mut self, i: usize, j: usize) {
        self.swap(i, j);
    }
    fn rotate_items(&mut self, k: usize, left: bool) {
        if left {
            self.rotate_left(k);
        } else {
            self.rotate_right(k);
        }
    }
    fn remove_item(&mut self, index: usize) {
        self.remove(index);
    }
}

impl PartialEq for Buffer {
    fn eq(&self, other: &Self) -> bool {
        if self.len() != other.len() {
            return false;
        }
        match (self, other) {
            (Self::Packed(a), Self::Packed(b)) if a.kind == b.kind => {
                if a.kind == Kind::Float {
                    a.data
                        .iter()
                        .zip(&b.data)
                        .all(|(&x, &y)| f64::from_bits(x) == f64::from_bits(y))
                } else {
                    Arc::ptr_eq(a, b) || a.data == b.data
                }
            }
            (Self::Packed(a), Self::Packed(b)) => a
                .data
                .iter()
                .zip(&b.data)
                .all(|(&x, &y)| a.kind.value(x) == b.kind.value(y)),
            (Self::Packed(p), Self::Values(v)) | (Self::Values(v), Self::Packed(p)) => p
                .data
                .iter()
                .zip(v.iter())
                .all(|(&w, val)| p.kind.value(w) == *val),
            (Self::Values(a), Self::Values(b)) => a == b,
            // Element by element, as values compare (a NaN equals nothing).
            (Self::Bytes(a), Self::Bytes(b)) => a.bytes() == b.bytes(),
            (Self::Dense(a), Self::Dense(b)) => a.lanes == b.lanes,
            (Self::Bytes(_), _)
            | (_, Self::Bytes(_))
            | (Self::Dense(_), _)
            | (_, Self::Dense(_))
            | (Self::Nullable(_), _)
            | (_, Self::Nullable(_)) => (0..self.len()).all(|i| self.item(i) == other.item(i)),
        }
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
            Self::Bytes(x) => x.view.get_or_init(|| x.values().into()),
            Self::Dense(xs) => xs.view.get_or_init(|| self.values_vec().into()),
            Self::Nullable(xs) => xs.view.get_or_init(|| xs.values().into()),
        }
    }
}

#[cold]
#[inline(never)]
fn out_of_bounds(i: i64, len: usize, span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-R007",
        span,
        format!("index {i} out of bounds for length {len}"),
    )
}

#[inline(always)]
pub fn offset(i: i64, len: usize, span: Span) -> Fallible<usize> {
    if (i as u64) < (len as u64) {
        Ok(i as usize)
    } else {
        Err(out_of_bounds(i, len, span))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn join_allocates_the_result_once() {
        let ints = |xs: std::ops::Range<i64>| {
            Buffer::from(xs.map(|x| Value::Lit(Literal::Int(x))).collect::<Vec<_>>())
        };
        let texts =
            |n: usize| Buffer::from(vec![Value::Lit(Literal::String("x".to_owned().into())); n]);
        let (a, b, c) = (ints(0..100), ints(100..107), ints(107..300));
        let joined = Buffer::join(vec![a.clone(), ints(0..0), b, c.clone(), a.clone()]);
        let Buffer::Packed(p) = &joined else {
            panic!("packed words")
        };
        assert_eq!(p.data.capacity(), 400);
        let expected: Vec<u64> = (0..300).chain(0..100).collect();
        assert_eq!(p.data, expected);
        // The parts keep their own storage.
        assert_eq!((a.len(), c.len()), (100, 193));

        let boxed = texts(3);
        let joined = Buffer::join(vec![boxed.clone(), texts(4), boxed.clone()]);
        let Buffer::Values(xs) = &joined else {
            panic!("boxed values")
        };
        assert_eq!((xs.len(), xs.capacity(), boxed.len()), (10, 10, 3));

        let float = |x: f32| Buffer::dense(Lanes::F32(vec![x; 5]));
        let shared = float(1.0);
        let joined = Buffer::join(vec![shared.clone(), float(2.0), float(3.0)]);
        let Buffer::Dense(d) = &joined else {
            panic!("dense lanes")
        };
        let Lanes::F32(xs) = &d.lanes else {
            panic!("binary32 lanes")
        };
        assert_eq!((xs.len(), xs.capacity(), shared.len()), (15, 15, 5));

        // A part in another layout is boxed into the one result.
        let joined = Buffer::join(vec![ints(0..2), texts(2), ints(2..4)]);
        let Buffer::Values(xs) = &joined else {
            panic!("boxed values")
        };
        assert_eq!((xs.len(), xs.capacity()), (6, 6));

        // One part, or none with items, needs no allocation.
        let only = Buffer::join(vec![ints(0..0), a.clone(), ints(0..0)]);
        let (Buffer::Packed(x), Buffer::Packed(y)) = (&only, &a) else {
            panic!("packed words")
        };
        assert!(Arc::ptr_eq(x, y));
        assert!(Buffer::join(vec![ints(0..0), ints(0..0)]).is_empty());
        assert!(Buffer::join(vec![]).is_empty());
    }

    #[test]
    fn join_grows_a_first_part_with_one_owner() {
        let Buffer::Packed(mut p) = Buffer::packed(Kind::Int, vec![1, 2]) else {
            unreachable!()
        };
        Arc::get_mut(&mut p).unwrap().data.reserve(100);
        let at = p.data.as_ptr();
        let part = Buffer::packed(Kind::Int, vec![3]);
        let joined = Buffer::join(vec![Buffer::Packed(p), part.clone(), part]);
        let Buffer::Packed(p) = joined else {
            panic!("packed words")
        };
        assert_eq!((p.data.as_ptr(), &p.data[..]), (at, &[1, 2, 3, 3][..]));
    }

    /// #1065: octets once turned every append into a copy of the whole array.
    #[test]
    fn octets_are_appended_in_place() {
        let octets = |xs: &[u8]| {
            let Value::Array(xs, _) = crate::bytes::dense(xs.to_vec()) else {
                unreachable!()
            };
            xs
        };
        let words = |xs: &Buffer| {
            let Buffer::Packed(p) = xs else {
                panic!("packed words")
            };
            assert!(p.kind == Kind::Int);
            (p.data.as_ptr(), p.data.clone())
        };
        let first = octets(&[1, 2]);
        let mut xs = first.clone();
        xs.extend(&octets(&[3]));
        assert_eq!(words(&xs).1, [1, 2, 3]);
        assert_eq!(first.len(), 2);
        let Buffer::Packed(p) = &mut xs else {
            unreachable!()
        };
        Arc::get_mut(p).unwrap().data.reserve(100);
        let at = words(&xs).0;
        xs.extend(&octets(&[255]));
        let xs = Buffer::join(vec![xs, octets(&[4]), octets(&[5, 6])]);
        assert_eq!(words(&xs), (at, vec![1, 2, 3, 255, 4, 5, 6]));

        // A shared array and one of another kind keep their own storage.
        let shared = xs.clone();
        let mut grown = xs;
        grown.extend(&octets(&[7]));
        assert_eq!((shared.len(), grown.len()), (7, 8));
        // `Io.read` and `bytes.utf8` return the layout of compiled loops (#1066).
        let Value::Array(read, 1) = Value::packed_bytes(&[8, 9]) else {
            panic!("a flat array")
        };
        assert_eq!(words(&read).1, [8, 9]);
        let mut octet = octets(&[1]);
        octet.extend(&Buffer::packed(Kind::Int, vec![1 << 40]));
        assert_eq!(words(&octet).1, [1, 1 << 40]);
    }

    #[test]
    fn numeric_lanes_preserve_bits_snapshots_and_missing_slots() {
        let span = Span::default();
        let narrow = |x: f32| Value::Lit(Literal::Narrow(shiki_syntax::Dtype::F32, f64::from(x)));
        let pair = |x: f64| {
            crate::science::tracked(shiki_syntax::Numeric::Complex(None), vec![x, -x], None)
        };
        for values in [
            vec![narrow(-0.), narrow(f32::from_bits(1))],
            vec![pair(1.), pair(2.)],
        ] {
            let Value::Array(mut xs, _) = Value::array(values.clone(), span).unwrap() else {
                unreachable!()
            };
            let Buffer::Dense(p) = &xs else {
                panic!("boxed numeric array")
            };
            match &p.lanes {
                Lanes::F32(v) => assert_eq!(
                    v.iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                    [0x80000000, 1]
                ),
                Lanes::Complex(v) => assert_eq!(v.as_slice(), [[1., -1.], [2., -2.]]),
            }
            let snapshot = crate::views::Window::whole(xs.clone());
            let result = crate::science::fourier(&xs, "fft", span).unwrap();
            assert!(
                matches!(result,Value::Variant(ref tag,ref fields,_) if tag.as_str()=="Ok" && matches!(fields[0],Value::Array(Buffer::Dense(_),_)))
            );
            assert!(p.view.get().is_none());
            xs.replace(0, values[1].clone());
            xs.push(values[0].clone());
            assert!(snapshot.item(0) == values[0] && xs.item(0) == values[1]);
            assert!(matches!(snapshot.sub(1, 2).to_buffer(), Buffer::Dense(_)));
            let mut options = Buffer::from(vec![Value::none(), some(values[0].clone())]);
            options.replace(0, some(values[1].clone()));
            options.push(Value::none());
            assert!(
                matches!(&options,Buffer::Nullable(n) if matches!(n.inner,Buffer::Dense(_)) && n.null_count()==1)
            );
            assert!(options.item(0) == some(values[1].clone()));
        }
        assert!(matches!(
            Buffer::from(vec![crate::science::tracked(
                shiki_syntax::Numeric::Complex(None),
                vec![1., 2.],
                Some(vec![0, 1])
            )]),
            Buffer::Values(_)
        ));
    }

    #[test]
    fn complex_method_without_cli_linking() {
        let source = shiki_syntax::parse_file(
            "fn main() effects { Console } { println(Complex(3.0, 4.0).sqrt()) }",
            0,
        )
        .unwrap();
        let mut out = Vec::new();
        crate::check(&source).unwrap().run(&mut out).unwrap();
        assert_eq!(out, b"Complex(2, 1)\n");
    }

    #[test]
    fn tensor_data_and_slice_reuse_the_array_allocation() {
        let span = Span::default();
        let input = Value::packed_floats(vec![1., 2., 3., 4.]);
        let Value::Array(Buffer::Packed(original), _) = &input else {
            unreachable!()
        };
        let Value::Data(t) = crate::science::construct(
            shiki_syntax::Numeric::Tensor(shiki_syntax::Dtype::F64, vec![2, 2]),
            input.clone(),
            false,
            span,
        )
        .unwrap() else {
            unreachable!()
        };
        let Value::Array(Buffer::Packed(output), _) = t.method("data", &[], span).unwrap() else {
            unreachable!()
        };
        let Value::Slice(slice, _) = t.method("as_slice", &[], span).unwrap() else {
            unreachable!()
        };
        assert!(Arc::ptr_eq(original, &output));
        assert!(matches!(slice.buffer,Buffer::Packed(ref p) if Arc::ptr_eq(p,original)));
    }

    #[test]
    fn unique_pushes_grow_in_place_and_shared_pushes_copy_once() {
        let mut a = Buffer::from(vec![]);
        for i in 0..64 {
            a.push(Kind::Int.value(i));
        }
        let Buffer::Packed(p) = &a else {
            panic!("unpacked")
        };
        let before = p.data.as_ptr();
        let capacity = p.data.capacity();
        a.push(Kind::Int.value(64));
        let Buffer::Packed(p) = &a else {
            panic!("unpacked")
        };
        if p.data.len() <= capacity {
            assert_eq!(p.data.as_ptr(), before);
        }
        let snapshot = a.clone();
        a.push(Kind::Int.value(65));
        assert_eq!(snapshot.len(), 65);
        assert_eq!(a.len(), 66);
        // A different kind falls back to generic values, keeping every item.
        a.push(Value::Lit(Literal::String("x".into())));
        assert!(matches!(a, Buffer::Values(_)));
        assert!(a.item(65) == Kind::Int.value(65));
        let mut words = Buffer::from(vec![Value::Lit(Literal::String("a".into()))]);
        let shared = words.clone();
        words.extend(&Buffer::from(vec![Value::Lit(Literal::String("b".into()))]));
        assert_eq!((shared.len(), words.len()), (1, 2));
    }

    #[test]
    fn nullable_buffers_read_write_and_grow_like_boxed_options() {
        let int = |n: i64| Kind::Int.value(n as u64);
        let opt = |x: Option<i64>| x.map_or_else(Value::none, |n| some(int(n)));
        // 70 slots so the bitmap spans two words; every third is missing.
        let slots: Vec<Option<i64>> = (0..70).map(|i| (i % 3 != 1).then_some(i * 10)).collect();
        let boxed = || Buffer::Values(Arc::new(slots.iter().map(|&x| opt(x)).collect()));
        let mut valid = Validity::default();
        let mut words = Vec::new();
        for &x in &slots {
            valid.push(x.is_some());
            words.push(x.unwrap_or(0) as u64);
        }
        let packed = Buffer::nullable(Buffer::packed(Kind::Int, words), valid.finish()).unwrap();
        assert!(Buffer::nullable(packed.clone(), None).is_none());
        let Buffer::Nullable(n) = &packed else {
            panic!("not nullable")
        };
        assert_eq!((n.len(), n.null_count()), (70, 23));
        assert!(packed == boxed() && boxed() == packed);
        assert!(packed.iter().zip(boxed().iter()).all(|(a, b)| a == b));
        // Writes stay packed: a present value, a missing one, an append.
        let mut a = packed.clone();
        let mut b = boxed();
        for (i, x) in [(1, Some(-5)), (0, None), (69, Some(7)), (64, None)] {
            assert!(a.replace(i, opt(x)) == b.replace(i, opt(x)));
        }
        a.push(Value::none());
        b.push(Value::none());
        a.push(opt(Some(3)));
        b.push(opt(Some(3)));
        assert!(matches!(a, Buffer::Nullable(_)) && a == b);
        assert!(packed == boxed(), "a shared buffer keeps its contents");
        // Truncation clears the bits past the end.
        a.truncate(65);
        b.truncate(65);
        assert!(a == b);
        let Buffer::Nullable(n) = &a else {
            panic!("not nullable")
        };
        assert_eq!(
            n.null_count(),
            (0..65).filter(|&i| !n.is_present(i)).count()
        );
        // Concatenation of two nullable buffers stays packed.
        let mut c = packed.clone();
        c.extend(&a);
        let mut d = boxed();
        d.extend(&b);
        assert!(matches!(c, Buffer::Nullable(_)) && c == d);
        // A value of another kind and rearrangements fall back to values.
        let mut e = packed.clone();
        e.replace(2, some(Kind::Float.value(1.5f64.to_bits())));
        assert!(matches!(e, Buffer::Values(_)) && e.len() == 70);
        let mut f = packed.clone();
        let mut g = boxed();
        f.swap(0, 69);
        g.swap(0, 69);
        assert!(f == g);
        assert!(f.remove(3) == g.remove(3) && f == g);
        f.insert(5, opt(None));
        g.insert(5, opt(None));
        assert!(f == g);
        // Boxed options in a values buffer of strings stay shared.
        let texts = Buffer::from(vec![Value::Lit(Literal::String("x".into()))]);
        let wrapped = Buffer::nullable(texts.clone(), None).unwrap();
        assert!(wrapped.item(0) == some(Value::Lit(Literal::String("x".into()))));
        let mut unpacked = wrapped.clone();
        unpacked.unpack_nullable();
        assert!(matches!(unpacked, Buffer::Values(_)) && unpacked == wrapped);
    }

    #[test]
    fn nullable_message_charges_match_boxed_options() {
        let measure =
            |buffer| crate::ownership::measure(&Value::Array(buffer, 2), |_| Some(1)).unwrap();
        for inner in [
            Buffer::packed(Kind::Int, vec![1, 0, 3]),
            Buffer::from(vec![
                Value::Handle("cell", Arc::new(())),
                Value::Lit(Literal::Unit),
                Value::Lit(Literal::String("abc".into())),
            ]),
        ] {
            let column = Buffer::nullable(inner, Some(vec![0b101])).unwrap();
            let boxed = Buffer::from(column.values_vec());
            assert_eq!(measure(column), measure(boxed));
        }
    }

    #[test]
    fn validity_allocates_only_for_a_missing_slot() {
        let mut v = Validity::default();
        for _ in 0..100 {
            v.push(true);
        }
        assert!(v.finish().is_none());
        let mut v = Validity::default();
        for i in 0..130 {
            v.push(i != 129);
        }
        let bits = v.finish().unwrap();
        assert_eq!(bits.len(), 3);
        assert!((0..129).all(|i| bit(&bits, i)) && !bit(&bits, 129));
        assert_eq!(all_valid(64), vec![u64::MAX]);
        assert_eq!(all_valid(65), vec![u64::MAX, 1]);
    }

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
