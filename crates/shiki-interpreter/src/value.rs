use shiki_syntax::{Closure, Diagnostic, Fallible, Literal, Span, Text};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fmt,
    hash::{BuildHasher, Hash, Hasher},
    sync::{Arc, OnceLock},
};

// Values can share immutable subtrees. There are no back references to mutable
// environments, so the heap is acyclic and Arc can reclaim it deterministically.
#[derive(Clone)]
pub enum Value {
    Data(Arc<crate::science::Data>),
    Lit(Literal),
    // Only the pure, synchronous callback of grad can observe these values.
    Tracked(f64, usize),
    Array(crate::array::Buffer, usize),
    Queue(Arc<crate::queue::Queue>, usize),
    /// A struct of arrays (ADR 0109): one column per field of a struct.
    Soa(Arc<crate::soa::Soa>, usize),
    Map(Arc<ValueMap>, usize),
    Set(Arc<BTreeSet<Key>>),
    EnumSet(Arc<EnumSet>),
    EnumMap(Arc<EnumMap>, usize),
    NamedFn(String),
    // Typed storage admits Send payloads only. Its per-run ownership graph
    // rejects back edges before a queue or state cell retains a handle.
    // WebAssembly programs hold their cooperative channels here (ADR 0181).
    Handle(&'static str, Arc<dyn std::any::Any + Send + Sync>),
    Closure(Arc<Closure>, Arc<HashMap<String, Value>>, usize),
    /// A shared mutable cell (ADR 0148). Its payload holds only data (no
    /// function, iterator or cell), so the heap stays acyclic.
    /// `None` only after an `update` callback failed (the payload was moved
    /// into the callback so that it can be updated in place).
    Cell(Arc<std::sync::Mutex<Option<Value>>>),
    Iterator(Arc<Pipeline>, usize),
    Variant(Tag, Arc<[Value]>, usize),
    Record(Tag, Arc<Fields>, usize),
    /// `Slice[T]` (ADR 0252): a range of an array's storage, shared.
    Slice(crate::views::Window, usize),
    /// `StrView` (ADR 0252): a range of a string's text, shared.
    StrView(crate::views::TextView),
}

/// The tag of a variant or the name of a record (ADR 0229). The tags of
/// the standard variants are static and the others are shared, so neither
/// building nor copying a value allocates a name.
#[derive(Clone)]
pub struct Tag(TagText);

#[derive(Clone)]
enum TagText {
    Static(&'static str),
    Shared(Arc<str>),
    Named(Arc<NamedTag>),
}

// Shared by every construction of a flat Core variant. Keep payloads in
// declaration order for switches, and visit them in name order for display.
#[derive(Clone)]
struct NamedTag {
    name: String,
    fields: Vec<(usize, String)>,
}

/// The payload of a variant without one, shared by all of them.
pub fn no_fields() -> Arc<[Value]> {
    static EMPTY: std::sync::LazyLock<Arc<[Value]>> = std::sync::LazyLock::new(|| Arc::from([]));
    EMPTY.clone()
}

/// Tags that need no allocation.
const STATIC_TAGS: &[&str] = &[
    "Some",
    "None",
    "Ok",
    "Err",
    shiki_syntax::TUPLE,
    "Less",
    "Equal",
    "Greater",
];

impl Tag {
    pub(crate) fn named(name: String, fields: impl Iterator<Item = String>) -> Self {
        let mut fields: Vec<_> = fields.enumerate().collect();
        fields.sort_by(|a, b| a.1.cmp(&b.1));
        Self(TagText::Named(Arc::new(NamedTag { name, fields })))
    }

    pub const fn from_static(text: &'static str) -> Self {
        Self(TagText::Static(text))
    }

    /// The payload slot and name of each field of a flat struct-like
    /// variant, in name order.
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn fields(&self) -> Option<&[(usize, String)]> {
        match &self.0 {
            TagText::Named(tag) => Some(&tag.fields),
            _ => None,
        }
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        match &self.0 {
            TagText::Static(s) => s,
            TagText::Shared(s) => s,
            TagText::Named(tag) => &tag.name,
        }
    }
}

impl From<&str> for Tag {
    fn from(text: &str) -> Self {
        match STATIC_TAGS.iter().find(|t| **t == text) {
            Some(t) => Self(TagText::Static(t)),
            None => Self(TagText::Shared(Arc::from(text))),
        }
    }
}

impl From<String> for Tag {
    fn from(text: String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<&String> for Tag {
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<Tag> for String {
    fn from(tag: Tag) -> Self {
        tag.as_str().to_owned()
    }
}

impl std::ops::Deref for Tag {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Tag {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl std::borrow::Borrow<str> for Tag {
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl PartialEq for Tag {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (TagText::Shared(a), TagText::Shared(b)) if Arc::ptr_eq(a, b) => true,
            _ => self.as_str() == other.as_str(),
        }
    }
}

impl Eq for Tag {}

impl PartialEq<str> for Tag {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Tag {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for Tag {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<Tag> for str {
    fn eq(&self, other: &Tag) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<Tag> for &str {
    fn eq(&self, other: &Tag) -> bool {
        *self == other.as_str()
    }
}

impl PartialEq<Tag> for String {
    fn eq(&self, other: &Tag) -> bool {
        self == other.as_str()
    }
}

impl PartialOrd for Tag {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Tag {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl std::hash::Hash for Tag {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::fmt::Debug for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

/// The fields of a record, in name order. The records a struct literal
/// builds share its names, so building one allocates only its values, and a
/// field is found by comparing a few names rather than walking a tree
/// (ADR 0229). Iteration, equality and ordering follow the names, as they
/// did for a map keyed by name.
#[derive(Clone, Default)]
pub struct Fields {
    names: Arc<[String]>,
    values: Vec<Value>,
    /// Ends the `Wit.call` session that this record owns (ADR 0364).
    owner: Option<Arc<dyn std::any::Any + Send + Sync>>,
}

pub(crate) const BIGINT_SLOT: &str = "@bigint:";

/// The source spelling of a record field, without the seed's BigInt storage marker.
pub fn written_field(name: &str) -> &str {
    name.strip_prefix(BIGINT_SLOT).unwrap_or(name)
}

impl Fields {
    /// Fields from names in ascending order and their values.
    pub fn from_parts(names: Arc<[String]>, values: Vec<Value>) -> Self {
        debug_assert!(names.windows(2).all(|w| w[0] < w[1]));
        debug_assert_eq!(names.len(), values.len());
        Self {
            names,
            values,
            owner: None,
        }
    }

    #[cfg(not(target_family = "wasm"))]
    pub fn own(&mut self, owner: Arc<dyn std::any::Any + Send + Sync>) {
        self.owner = Some(owner);
    }

    pub fn owns(&self) -> bool {
        self.owner.is_some()
    }

    #[inline]
    fn position(&self, key: &str) -> Option<usize> {
        if self.names.len() <= 8 {
            self.names.iter().position(|n| n == key)
        } else {
            self.names.binary_search_by(|n| n.as_str().cmp(key)).ok()
        }
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.position(key).map(|i| &self.values[i])
    }

    #[inline]
    pub fn get_mut(&mut self, key: &str) -> Option<&mut Value> {
        self.position(key).map(|i| &mut self.values[i])
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.position(key).is_some()
    }

    /// Set a field, adding it if the record has no field of that name.
    pub fn insert(&mut self, key: String, value: Value) -> Option<Value> {
        if let Some(i) = self.position(&key) {
            return Some(std::mem::replace(&mut self.values[i], value));
        }
        let i = self.names.partition_point(|n| *n < key);
        let mut names = self.names.to_vec();
        names.insert(i, key);
        self.names = names.into();
        self.values.insert(i, value);
        None
    }

    pub fn remove(&mut self, key: &str) -> Option<Value> {
        let i = self.position(key)?;
        let mut names = self.names.to_vec();
        names.remove(i);
        self.names = names.into();
        Some(self.values.remove(i))
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn names(&self) -> &Arc<[String]> {
        &self.names
    }

    pub fn iter(
        &self,
    ) -> std::iter::Zip<std::slice::Iter<'_, String>, std::slice::Iter<'_, Value>> {
        self.names.iter().zip(self.values.iter())
    }

    pub(crate) fn written(&self) -> impl Iterator<Item = (&str, &Value)> {
        // Only compiler storage for BigInt keys needs a new sort order.
        // Ordinary records keep their allocation-free, sorted iterator.
        let mut entries = Vec::new();
        if self.names.first().is_some_and(|n| n.starts_with('@')) {
            entries.extend(self.iter().map(|(n, v)| (written_field(n), v)));
            entries.sort_unstable_by_key(|(n, _)| *n);
        }
        self.iter()
            .skip(entries.len())
            .map(|(n, v)| (n.as_str(), v))
            .chain(entries)
    }

    pub fn iter_mut(
        &mut self,
    ) -> std::iter::Zip<std::slice::Iter<'_, String>, std::slice::IterMut<'_, Value>> {
        self.names.iter().zip(self.values.iter_mut())
    }

    pub fn keys(&self) -> std::slice::Iter<'_, String> {
        self.names.iter()
    }

    pub fn values(&self) -> std::slice::Iter<'_, Value> {
        self.values.iter()
    }

    pub fn values_mut(&mut self) -> std::slice::IterMut<'_, Value> {
        self.values.iter_mut()
    }

    pub fn into_values(self) -> std::vec::IntoIter<Value> {
        self.values.into_iter()
    }
}

impl From<BTreeMap<String, Value>> for Fields {
    fn from(map: BTreeMap<String, Value>) -> Self {
        let (names, values): (Vec<String>, Vec<Value>) = map.into_iter().unzip();
        Self {
            names: names.into(),
            values,
            owner: None,
        }
    }
}

impl FromIterator<(String, Value)> for Fields {
    fn from_iter<I: IntoIterator<Item = (String, Value)>>(iter: I) -> Self {
        iter.into_iter().collect::<BTreeMap<_, _>>().into()
    }
}

impl IntoIterator for Fields {
    type Item = (String, Value);
    type IntoIter = std::iter::Zip<std::vec::IntoIter<String>, std::vec::IntoIter<Value>>;
    fn into_iter(self) -> Self::IntoIter {
        self.names
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .zip(self.values)
    }
}

impl<'a> IntoIterator for &'a Fields {
    type Item = (&'a String, &'a Value);
    type IntoIter = std::iter::Zip<std::slice::Iter<'a, String>, std::slice::Iter<'a, Value>>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<K: std::borrow::Borrow<str> + ?Sized> std::ops::Index<&K> for Fields {
    type Output = Value;
    fn index(&self, key: &K) -> &Value {
        self.get(key.borrow()).expect("checked field")
    }
}

impl PartialEq for Fields {
    fn eq(&self, other: &Self) -> bool {
        (Arc::ptr_eq(&self.names, &other.names) || self.names == other.names)
            && self.values == other.values
    }
}

/// Where the fields of a struct literal go (ADR 0229): the record's sorted
/// field names and, for each field in source order, its slot.
#[derive(Clone, Debug)]
pub struct RecordLayout {
    pub name: Tag,
    pub names: Arc<[String]>,
    pub slots: Box<[usize]>,
}

/// Declaration-order metadata for a unit-only enum used by `EnumSet` and `EnumMap` (ADR 0110).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumLayout {
    pub name: String,
    pub variants: Vec<String>,
}

impl EnumLayout {
    pub fn new(name: impl Into<String>, variants: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            name: name.into(),
            variants,
        })
    }

    pub fn words_len(&self) -> usize {
        self.variants.len().div_ceil(64)
    }

    pub fn tail_mask(&self) -> u64 {
        let rem = self.variants.len() % 64;
        if rem == 0 {
            u64::MAX
        } else {
            (1u64 << rem) - 1
        }
    }

    pub fn ordinal(&self, tag: &str) -> usize {
        self.variants
            .iter()
            .position(|v| v == tag)
            .expect("checked enum variant")
    }

    pub fn variant_value(&self, index: usize) -> Value {
        Value::Variant(self.variants[index].as_str().into(), Arc::from([]), 1)
    }
}

/// Compact multi-word bitset over a unit-only enum (ADR 0110).
/// Unused high bits above `layout.variants.len()` are always zero.
#[derive(Clone, PartialEq, Eq)]
pub struct EnumSet {
    pub layout: Arc<EnumLayout>,
    pub words: Vec<u64>,
}

impl EnumSet {
    pub fn empty(layout: Arc<EnumLayout>) -> Self {
        let words = vec![0u64; layout.words_len()];
        Self { layout, words }
    }

    pub fn all(layout: Arc<EnumLayout>) -> Self {
        let mut words = vec![u64::MAX; layout.words_len()];
        if let Some(last) = words.last_mut() {
            *last = layout.tail_mask();
        }
        Self { layout, words }
    }

    pub fn single(layout: Arc<EnumLayout>, tag: &str) -> Self {
        let mut set = Self::empty(layout);
        set.set_bit(set.layout.ordinal(tag));
        set
    }

    #[inline]
    pub fn set_bit(&mut self, index: usize) {
        self.words[index / 64] |= 1u64 << (index % 64);
    }

    #[inline]
    pub fn clear_bit(&mut self, index: usize) {
        self.words[index / 64] &= !(1u64 << (index % 64));
    }

    #[inline]
    pub fn has_bit(&self, index: usize) -> bool {
        (self.words[index / 64] & (1u64 << (index % 64))) != 0
    }

    pub fn contains_tag(&self, tag: &str) -> bool {
        self.has_bit(self.layout.ordinal(tag))
    }

    pub fn len(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.words.iter().all(|&w| w == 0)
    }

    pub fn union(&self, other: &Self) -> Self {
        let words = self
            .words
            .iter()
            .zip(&other.words)
            .map(|(&a, &b)| a | b)
            .collect();
        Self {
            layout: self.layout.clone(),
            words,
        }
    }

    pub fn intersection(&self, other: &Self) -> Self {
        let words = self
            .words
            .iter()
            .zip(&other.words)
            .map(|(&a, &b)| a & b)
            .collect();
        Self {
            layout: self.layout.clone(),
            words,
        }
    }

    pub fn difference(&self, other: &Self) -> Self {
        let words = self
            .words
            .iter()
            .zip(&other.words)
            .map(|(&a, &b)| a & !b)
            .collect();
        Self {
            layout: self.layout.clone(),
            words,
        }
    }

    pub fn symmetric_difference(&self, other: &Self) -> Self {
        let words = self
            .words
            .iter()
            .zip(&other.words)
            .map(|(&a, &b)| a ^ b)
            .collect();
        Self {
            layout: self.layout.clone(),
            words,
        }
    }

    pub fn is_subset(&self, other: &Self) -> bool {
        self.words
            .iter()
            .zip(&other.words)
            .all(|(&a, &b)| (a & !b) == 0)
    }

    pub fn is_superset(&self, other: &Self) -> bool {
        other.is_subset(self)
    }

    /// Variant indices present in the set, strictly in declaration order.
    pub fn iter_indices(&self) -> Vec<usize> {
        let mut out = Vec::with_capacity(self.len());
        for (wi, &word) in self.words.iter().enumerate() {
            let mut w = word;
            while w != 0 {
                let tz = w.trailing_zeros() as usize;
                out.push(wi * 64 + tz);
                w &= w - 1;
            }
        }
        out
    }

    pub fn to_values(&self) -> Vec<Value> {
        self.iter_indices()
            .into_iter()
            .map(|i| self.layout.variant_value(i))
            .collect()
    }
}

/// Exhaustive dense map indexed by every variant of a unit-only enum (ADR 0110).
#[derive(Clone, PartialEq)]
pub struct EnumMap {
    pub layout: Arc<EnumLayout>,
    pub values: Vec<Value>,
}

impl EnumMap {
    pub fn get_tag(&self, tag: &str) -> Value {
        self.values[self.layout.ordinal(tag)].clone()
    }

    pub fn get_value(&self, key: &Value) -> Value {
        let Value::Variant(tag, _, _) = key else {
            unreachable!("checked enum key")
        };
        self.get_tag(tag)
    }
}

/// One evaluated projection of an assignment target: `p.items[i] = v`
/// writes `p` through `[Field("items"), Index(i, span)]`.
#[derive(Clone)]
pub enum Step<'a> {
    Field(&'a str),
    Index(i64, Span),
    EnumKey(String),
}

impl<'a> Step<'a> {
    pub fn from_index(value: Value, span: Span) -> Self {
        match value {
            Value::Lit(Literal::Int(i)) => Self::Index(i, span),
            Value::Variant(tag, _, _) => Self::EnumKey(tag.into()),
            _ => unreachable!("checked index"),
        }
    }
}

// Only types with total equality are accepted by Ty::check_key. A value
// of a nominal type implementing Hash (ADR 0104) is a structural key.
#[derive(Clone, PartialEq, Eq)]
pub enum Key {
    Int(i64),
    Fixed(Box<shiki_syntax::Fixed>),
    Bool(bool),
    Char(char),
    String(Text),
    Data(Box<crate::hooks::Data>),
}

impl Hash for Key {
    #[inline(always)]
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self {
            Self::String(s) => {
                state.write_u8(4);
                state.write(s.as_bytes());
            }
            Self::Int(n) => {
                state.write_u8(0);
                state.write_i64(*n);
            }
            Self::Fixed(n) => {
                state.write_u8(1);
                n.hash(state);
            }
            Self::Bool(b) => {
                state.write_u8(2);
                state.write_u8(u8::from(*b));
            }
            Self::Char(c) => {
                state.write_u8(3);
                state.write_u32(*c as u32);
            }
            Self::Data(d) => {
                state.write_u8(5);
                d.hash(state);
            }
        }
    }
}

#[inline(always)]
fn fold_mul(a: u64, b: u64) -> u64 {
    let wide = u128::from(a).wrapping_mul(u128::from(b));
    (wide as u64) ^ ((wide >> 64) as u64)
}

fn map_hash_secrets() -> [u64; 3] {
    static SECRETS: OnceLock<[u64; 3]> = OnceLock::new();
    *SECRETS.get_or_init(|| {
        let state = std::collections::hash_map::RandomState::new();
        [
            state.hash_one(0x9e37_79b9_7f4a_7c15u64) | 1,
            state.hash_one(0xa076_1d64_78bd_642fu64) | 1,
            state.hash_one(0xe703_7ed1_a0b4_28dbu64) | 1,
        ]
    })
}

/// Fast per-process-seeded folded-multiply hasher for [`ValueMap`] (ADR 0249).
/// Uses three random per-process secrets and a 128-bit folded multiply per word
/// so both low bucket bits and SwissTable's top 7-bit H2 tag have full entropy.
#[derive(Clone, Copy, Default)]
pub struct FastBuildHasher;

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline(always)]
    fn build_hasher(&self) -> Self::Hasher {
        let [s0, s1, s2] = map_hash_secrets();
        FastHasher { acc: s0, s1, s2 }
    }
}

pub struct FastHasher {
    acc: u64,
    s1: u64,
    s2: u64,
}

impl FastHasher {
    #[inline(always)]
    fn mix(&mut self, word: u64) {
        self.acc = fold_mul(self.acc ^ self.s1, word ^ self.s2);
    }
}

impl Hasher for FastHasher {
    #[inline(always)]
    fn write(&mut self, mut bytes: &[u8]) {
        let len = bytes.len() as u64;
        while let Some((chunk, rest)) = bytes.split_first_chunk::<8>() {
            self.mix(u64::from_ne_bytes(*chunk));
            bytes = rest;
        }
        if let Some((chunk, rest)) = bytes.split_first_chunk::<4>() {
            self.mix(u64::from(u32::from_ne_bytes(*chunk)));
            bytes = rest;
        }
        if let Some((chunk, rest)) = bytes.split_first_chunk::<2>() {
            self.mix(u64::from(u16::from_ne_bytes(*chunk)));
            bytes = rest;
        }
        if let Some(&b) = bytes.first() {
            self.mix(u64::from(b));
        }
        self.mix(len);
    }

    #[inline(always)]
    fn write_u8(&mut self, i: u8) {
        self.mix(u64::from(i));
    }

    #[inline(always)]
    fn write_u16(&mut self, i: u16) {
        self.mix(u64::from(i));
    }

    #[inline(always)]
    fn write_u32(&mut self, i: u32) {
        self.mix(u64::from(i));
    }

    #[inline(always)]
    fn write_u64(&mut self, i: u64) {
        self.mix(i);
    }

    #[inline(always)]
    fn write_u128(&mut self, i: u128) {
        self.mix(i as u64);
        self.mix((i >> 64) as u64);
    }

    #[inline(always)]
    fn write_usize(&mut self, i: usize) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_i8(&mut self, i: i8) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_i16(&mut self, i: i16) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_i32(&mut self, i: i32) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_i64(&mut self, i: i64) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn write_i128(&mut self, i: i128) {
        self.mix(i as u64);
        self.mix((i >> 64) as u64);
    }

    #[inline(always)]
    fn write_isize(&mut self, i: isize) {
        self.mix(i as u64);
    }

    #[inline(always)]
    fn finish(&self) -> u64 {
        self.acc
    }
}

/// Hash-indexed map with a lazily initialized, incrementally maintained ordered
/// key index (ADR 0249).
///
/// Lookups and updates run in O(1) average time. Hash-only workloads never
/// allocate the ordered index. Once an ordered query (`min`, `max`, `range`,
/// `iter`, `keys`, `values`, `entries`, `Display`) initializes the `BTreeSet`,
/// subsequent key additions and removals update it incrementally in O(log n)
/// while value-only overwrites remain O(1).
#[allow(clippy::mutable_key_type)]
pub struct ValueMap {
    entries: HashMap<Key, Value, FastBuildHasher>,
    order: OnceLock<BTreeSet<Key>>,
}

#[allow(clippy::mutable_key_type)]
impl Default for ValueMap {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(clippy::mutable_key_type)]
impl Clone for ValueMap {
    fn clone(&self) -> Self {
        let order = OnceLock::new();
        if let Some(tree) = self.order.get() {
            let _ = order.set(tree.clone());
        }
        Self {
            entries: self.entries.clone(),
            order,
        }
    }
}

#[allow(clippy::mutable_key_type)]
impl PartialEq for ValueMap {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

#[allow(clippy::mutable_key_type)]
impl FromIterator<(Key, Value)> for ValueMap {
    fn from_iter<T: IntoIterator<Item = (Key, Value)>>(iter: T) -> Self {
        Self {
            entries: iter.into_iter().collect(),
            order: OnceLock::new(),
        }
    }
}

#[allow(clippy::mutable_key_type)]
impl ValueMap {
    #[inline]
    pub fn new() -> Self {
        Self {
            entries: HashMap::with_hasher(FastBuildHasher),
            order: OnceLock::new(),
        }
    }

    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: HashMap::with_capacity_and_hasher(capacity, FastBuildHasher),
            order: OnceLock::new(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[inline]
    pub fn get(&self, key: &Key) -> Option<&Value> {
        self.entries.get(key)
    }

    #[inline]
    pub fn contains_key(&self, key: &Key) -> bool {
        self.entries.contains_key(key)
    }

    #[inline]
    pub fn insert(&mut self, key: Key, val: Value) -> Option<Value> {
        match self.entries.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut slot) => Some(slot.insert(val)),
            std::collections::hash_map::Entry::Vacant(slot) => {
                if let Some(tree) = self.order.get_mut() {
                    tree.insert(slot.key().clone());
                }
                slot.insert(val);
                None
            }
        }
    }

    #[inline]
    pub fn remove(&mut self, key: &Key) -> Option<Value> {
        let removed = self.entries.remove(key);
        if removed.is_some()
            && let Some(tree) = self.order.get_mut()
        {
            tree.remove(key);
        }
        removed
    }

    /// Increment an `Int` counter entry in one hash lookup (used by `counts`).
    #[inline]
    pub fn increment_int(&mut self, key: Key) {
        match self.entries.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let n = slot.get().integer() + 1;
                slot.insert(Value::Lit(Literal::Int(n)));
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                if let Some(tree) = self.order.get_mut() {
                    tree.insert(slot.key().clone());
                }
                slot.insert(Value::Lit(Literal::Int(1)));
            }
        }
    }

    /// Single-lookup `update` / `upsert`: updates an existing value in place
    /// (without touching the ordered index), or inserts `default` for a
    /// missing key (updating the ordered index in O(log n) if materialized).
    pub fn upsert_with<E>(
        &mut self,
        key: Key,
        default: Option<Value>,
        update: impl FnOnce(&Value) -> Result<Value, E>,
    ) -> Result<Option<&Value>, E> {
        match self.entries.entry(key) {
            std::collections::hash_map::Entry::Occupied(mut slot) => {
                let value = update(slot.get())?;
                slot.insert(value);
                Ok(Some(&*slot.into_mut()))
            }
            std::collections::hash_map::Entry::Vacant(slot) => match default {
                Some(v) => {
                    if let Some(tree) = self.order.get_mut() {
                        tree.insert(slot.key().clone());
                    }
                    let r = slot.insert(v);
                    Ok(Some(&*r))
                }
                None => Ok(None),
            },
        }
    }

    /// The lazily initialized `BTreeSet` of keys in ascending [`Key::cmp`] order.
    pub fn ordered_keys(&self) -> &BTreeSet<Key> {
        self.order
            .get_or_init(|| self.entries.keys().cloned().collect())
    }

    pub fn first_key_value(&self) -> Option<(&Key, &Value)> {
        if self.entries.is_empty() {
            return None;
        }
        self.ordered_keys().first().map(|k| (k, &self.entries[k]))
    }

    pub fn last_key_value(&self) -> Option<(&Key, &Value)> {
        if self.entries.is_empty() {
            return None;
        }
        self.ordered_keys().last().map(|k| (k, &self.entries[k]))
    }

    /// Entries in deterministic ascending key order.
    pub fn iter(&self) -> impl Iterator<Item = (&Key, &Value)> {
        self.ordered_keys().iter().map(|k| (k, &self.entries[k]))
    }

    /// Order-independent iteration over entries without building the ordered index.
    pub fn raw_iter(&self) -> impl Iterator<Item = (&Key, &Value)> {
        self.entries.iter()
    }

    /// Order-independent iteration over keys without building the ordered index.
    pub fn raw_keys(&self) -> impl Iterator<Item = &Key> {
        self.entries.keys()
    }

    /// Order-independent iteration over values without building the ordered index.
    pub fn raw_values(&self) -> impl Iterator<Item = &Value> {
        self.entries.values()
    }
}

/// Keys of different kinds order by kind, in declaration order, and keys
/// of one kind by value. Every lookup in a `Map` or `Set` compares its key
/// with a dozen or more stored keys, so two strings or two integers are
/// compared inline, and strings without a `memcmp` call.
impl Ord for Key {
    #[inline(always)]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::String(a), Self::String(b)) => compare_bytes(a.as_bytes(), b.as_bytes()),
            (Self::Int(a), Self::Int(b)) => a.cmp(b),
            _ => self.cmp_other(other),
        }
    }
}

impl PartialOrd for Key {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// The order of `str`: bytes compared lexicographically, then lengths.
/// Short strings, which keys usually are, are compared eight and four
/// bytes at a time as big-endian words.
#[inline(always)]
fn compare_bytes(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
    #[inline(never)]
    fn long(a: &[u8], b: &[u8]) -> std::cmp::Ordering {
        a.cmp(b)
    }
    let n = a.len().min(b.len());
    if n > 64 {
        return long(a, b);
    }
    let (mut x, mut y) = (&a[..n], &b[..n]);
    while let (Some((p, rest_x)), Some((q, rest_y))) =
        (x.split_first_chunk::<8>(), y.split_first_chunk::<8>())
    {
        let (p, q) = (u64::from_be_bytes(*p), u64::from_be_bytes(*q));
        if p != q {
            return p.cmp(&q);
        }
        (x, y) = (rest_x, rest_y);
    }
    if let (Some((p, rest_x)), Some((q, rest_y))) =
        (x.split_first_chunk::<4>(), y.split_first_chunk::<4>())
    {
        let (p, q) = (u32::from_be_bytes(*p), u32::from_be_bytes(*q));
        if p != q {
            return p.cmp(&q);
        }
        (x, y) = (rest_x, rest_y);
    }
    for (p, q) in x.iter().zip(y) {
        if p != q {
            return p.cmp(q);
        }
    }
    a.len().cmp(&b.len())
}

impl Key {
    /// [`Ord::cmp`] of the keys that are not both strings or both integers.
    #[inline(never)]
    fn cmp_other(&self, other: &Self) -> std::cmp::Ordering {
        match (self, other) {
            (Self::Fixed(a), Self::Fixed(b)) => a.cmp(b),
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::Char(a), Self::Char(b)) => a.cmp(b),
            (Self::Data(a), Self::Data(b)) => a.cmp(b),
            _ => self.kind().cmp(&other.kind()),
        }
    }

    /// The position of the key's kind in the order of keys.
    fn kind(&self) -> u8 {
        match self {
            Self::Int(_) => 0,
            Self::Fixed(_) => 1,
            Self::Bool(_) => 2,
            Self::Char(_) => 3,
            Self::String(_) => 4,
            Self::Data(_) => 5,
        }
    }

    pub fn from_value(value: &Value) -> Self {
        match value {
            Value::Lit(Literal::Int(n)) => Self::Int(*n),
            Value::Lit(Literal::Fixed(n)) => Self::Fixed(n.clone()),
            Value::Lit(Literal::Bool(b)) => Self::Bool(*b),
            Value::Lit(Literal::Char(c)) => Self::Char(*c),
            Value::Lit(Literal::String(s)) => Self::String(s.clone()),
            _ => Self::Data(Box::new(crate::hooks::Data(value.clone()))),
        }
    }
    pub fn into_key(value: Value) -> Self {
        match value {
            Value::Lit(Literal::Int(n)) => Self::Int(n),
            Value::Lit(Literal::Fixed(n)) => Self::Fixed(n),
            Value::Lit(Literal::Bool(b)) => Self::Bool(b),
            Value::Lit(Literal::Char(c)) => Self::Char(c),
            Value::Lit(Literal::String(s)) => Self::String(s),
            value => Self::Data(Box::new(crate::hooks::Data(value))),
        }
    }
    pub(crate) fn value(&self) -> Value {
        Value::Lit(match self {
            Self::Int(n) => Literal::Int(*n),
            Self::Fixed(n) => Literal::Fixed(n.clone()),
            Self::Bool(b) => Literal::Bool(*b),
            Self::Char(c) => Literal::Char(*c),
            Self::String(s) => Literal::String(s.clone()),
            Self::Data(d) => return d.0.clone(),
        })
    }
}

#[derive(Clone)]
pub enum Source {
    // A reusable recipe. Only a traversal owns suspended execution state.
    Generator(String, Arc<HashMap<String, Value>>),
    Zip(Arc<Pipeline>, Arc<Pipeline>),
    Chain(Arc<Pipeline>, Arc<Pipeline>),
    FlatMap(Arc<Pipeline>, Value),
    /// Each item of an iterator of arrays, iterators, options or results.
    Flatten(Arc<Pipeline>),
    /// A separator inserted between every adjacent pair of items (#446).
    Intersperse(Arc<Pipeline>, Value),
    /// The items of a finite recipe, repeated without end (ADR 0115).
    Cycle(Arc<Pipeline>),
    Reverse(Arc<Pipeline>),
    Array(crate::array::Buffer),
    Chars(Arc<str>),
    /// The items of a `Slice[T]` (ADR 0252).
    Window(crate::views::Window),
    /// The chars of a `StrView` (ADR 0252).
    Text(crate::views::TextView),
    Heap(Arc<crate::queue::Queue>),
    Keys(Arc<ValueMap>),
    Values(Arc<ValueMap>),
    Entries(Arc<ValueMap>),
    MapRange(Arc<ValueMap>, std::ops::Bound<Key>, std::ops::Bound<Key>),
    Set(Arc<BTreeSet<Key>>),
    SetRange(
        Arc<BTreeSet<Key>>,
        std::ops::Bound<Key>,
        std::ops::Bound<Key>,
    ),
    EnumSet(Arc<EnumSet>),
    EnumMapKeys(Arc<EnumMap>),
    EnumMapValues(Arc<EnumMap>),
    EnumMapEntries(Arc<EnumMap>),
    Range(std::ops::Range<i64>),
    Inclusive(std::ops::RangeInclusive<i64>),
    /// `0u8..<10u8` (exclusive) or `lo..=hi` (inclusive) of a fixed-width
    /// integer type (#216).
    Fixed(shiki_syntax::Fixed, shiki_syntax::Fixed, bool),
    /// `count` integers from `start`, `step` apart: a range after `skip`
    /// and `step_by`, which jump instead of visiting skipped integers.
    Stepped {
        start: i64,
        step: u64,
        count: u64,
    },
    // A value implementing the standard Iterator trait (ADR 0104). Each
    // traversal starts from this state and calls its `next` hook.
    Unfold(Value),
}

impl Source {
    /// An integer range as `(first, step, count)`. The count is wide because
    /// `Int.MIN..=Int.MAX` holds 2^64 integers, one more than `u64` counts.
    fn progression(&self) -> Option<(i64, u64, u128)> {
        let count = |a: i64, b: i128| (b - i128::from(a)).max(0) as u128;
        match self {
            Self::Range(r) => Some((r.start, 1, count(r.start, r.end.into()))),
            Self::Inclusive(r) => {
                Some((*r.start(), 1, count(*r.start(), i128::from(*r.end()) + 1)))
            }
            Self::Stepped { start, step, count } => Some((*start, *step, u128::from(*count))),
            _ => None,
        }
    }

    /// `skip(n)` or `step_by(n)` of an integer range with no other stage,
    /// computed in O(1) (`(0..=Int.MAX).step_by(Int.MAX)` has two items).
    /// A result that still holds 2^64 integers (`skip(0)` or `step_by(1)` of
    /// `Int.MIN..=Int.MAX`) is that whole range, which `Stepped` cannot count.
    pub(crate) fn jump(&self, op: &str, n: u64) -> Option<Self> {
        let (start, step, count) = self.progression()?;
        let (start, step, count) = match op {
            "skip" => {
                let skipped = u128::from(n).min(count);
                let start = i128::from(start) + skipped as i128 * i128::from(step);
                // An empty remainder keeps the last start, which is in range.
                let start = i64::try_from(start).unwrap_or(start.signum() as i64 * i64::MAX);
                (start, step, count - skipped)
            }
            "step_by" => (start, step.saturating_mul(n), count.div_ceil(u128::from(n))),
            _ => return None,
        };
        Some(match u64::try_from(count) {
            Ok(count) => Self::Stepped { start, step, count },
            Err(_) => Self::Inclusive(i64::MIN..=i64::MAX),
        })
    }

    pub fn pipeline(self) -> Arc<Pipeline> {
        Arc::new(Pipeline {
            source: self,
            stages: vec![],
        })
    }
}

#[derive(Clone)]
pub struct Pipeline {
    pub source: Source,
    pub stages: Vec<Stage>,
}

#[derive(Clone)]
pub enum Stage {
    Enumerate(i64),
    ByteIndices(i64),
    /// The running accumulator and the step function (ADR 0115).
    Scan(Value, Value),
    Map(Value),
    Filter(Value),
    FilterMap(Value),
    SkipWhile(Option<Value>),
    TakeWhile(Value),
    /// The `Some` payloads until the first `None` (ADR 0143).
    MapWhile(Value),
    StepBy {
        step: u64,
        remaining: u64,
    },
    Skip(u64),
    Take(u64),
}

// The checker excludes functions and iterators, including inside aggregates.
impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Lit(a), Self::Lit(b)) => a == b,
            // Nested values recurse once per level (ADR 0159).
            _ => crate::grow_stack(|| self.equal(other)),
        }
    }
}

impl Value {
    fn equal(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Lit(a), Self::Lit(b)) => a == b,
            (Self::Tracked(a, _), b) | (b, Self::Tracked(a, _)) => b.float() == Some(*a),
            (Self::Data(a), Self::Data(b)) => a == b,
            (Self::Array(a, _), Self::Array(b, _)) => a == b,
            (Self::Slice(a, _), Self::Slice(b, _)) => a.same(b),
            (Self::StrView(a), Self::StrView(b)) => a.as_str() == b.as_str(),
            (Self::Map(a, _), Self::Map(b, _)) => a == b,
            (Self::Set(a), Self::Set(b)) => a == b,
            (Self::EnumSet(a), Self::EnumSet(b)) => a == b,
            (Self::EnumMap(a, _), Self::EnumMap(b, _)) => a == b,
            (Self::Queue(a, _), Self::Queue(b, _)) => {
                !a.is_heap() && !b.is_heap() && a.len() == b.len() && a.items() == b.items()
            }
            (Self::Soa(a, _), Self::Soa(b, _)) => a.same(b),
            (Self::Record(n, a, _), Self::Record(m, b, _)) => {
                n == m
                    && match (tree_root(n, a), tree_root(m, b)) {
                        (Some(x), Some(y)) => tree_entries(x).eq(tree_entries(y)),
                        _ => a == b,
                    }
            }
            (Self::Variant(n, a, _), Self::Variant(m, b, _)) => n == m && a == b,
            _ => false,
        }
    }
}

/// The closed set of `std.exact` value types that print as numbers and take
/// operators (ADR 0086). Each is a record with one private canonical string.
pub fn exact_kind(name: &str) -> Option<&'static str> {
    match name {
        "std::exact::BigInt" => Some("BigInt"),
        "std::exact::Rational" => Some("Rational"),
        "std::exact::Decimal" => Some("Decimal"),
        "std::exact::BigFloat" => Some("BigFloat"),
        _ => None,
    }
}

/// The bytes of the canonical encoding of an exact number (ADR 0245).
const EXACT_LIMIT: usize = 1 << 20;

/// The canonical encoding of an exact record, or "" for a malformed one.
pub fn exact_text(fields: &Fields) -> &str {
    match fields.get("canonical") {
        Some(Value::Lit(Literal::String(s))) => s,
        _ => "",
    }
}

/// Exact negation is a sign flip on the canonical text: no arithmetic, no
/// allocation beyond one string, and zero (of any scale) stays unsigned.
fn negate_exact(s: &str) -> String {
    if let Some(rest) = s.strip_prefix('-') {
        return rest.to_owned();
    }
    let zero = s
        .split('/')
        .next()
        .unwrap_or(s)
        .bytes()
        .all(|b| b == b'0' || b == b'.');
    if zero { s.to_owned() } else { format!("-{s}") }
}

/// Write `text` as a Shiki literal between `quote`s (ADR 0121): a backslash,
/// the quote itself, `\n`, `\r`, `\t`, NUL and the other control
/// characters (Unicode Cc) are escaped; every other character is kept.
pub fn write_quoted(f: &mut impl fmt::Write, text: &str, quote: char) -> fmt::Result {
    f.write_char(quote)?;
    for c in text.chars() {
        match c {
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            '\r' => f.write_str("\\r")?,
            '\t' => f.write_str("\\t")?,
            '\0' => f.write_str("\\0")?,
            c if c == quote => {
                f.write_char('\\')?;
                f.write_char(c)?;
            }
            c if c.is_control() => write!(f, "\\u{{{:x}}}", c as u32)?,
            c => f.write_char(c)?,
        }
    }
    f.write_char(quote)
}

/// A value inside an array, collection, tuple, struct or enum payload:
/// strings and chars print as quoted literals, so `["a,b", "c"]` and
/// `Some("")` stay unambiguous (ADR 0121). Every other value prints as at
/// the top level.
pub struct Nested<'a>(pub &'a Value);

impl fmt::Display for Nested<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Value::Lit(Literal::String(s)) => write_quoted(f, s, '"'),
            Value::StrView(v) => write_quoted(f, v.as_str(), '"'),
            Value::Lit(Literal::Char(c)) => write_quoted(f, c.encode_utf8(&mut [0; 4]), '\''),
            v => v.fmt(f),
        }
    }
}

/// The name prefix of the record ADT of a quantity, followed by the unit
/// it prints (ADR 0288). F32 quantities use `@quantity_f32:` (ADR 0406).
pub const QUANTITY: &str = "@quantity:";
pub const QUANTITY_F32: &str = "@quantity_f32:";

fn write_magnitude(f: &mut fmt::Formatter<'_>, x: f64) -> fmt::Result {
    if x != 0.0 && x.is_finite() && !(1e-6..1e9).contains(&x.abs()) {
        write!(f, "{x:e}")
    } else {
        write!(f, "{x}")
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lit(_) | Self::Tracked(..) => self.show(f),
            // Nested values recurse once per level (ADR 0159).
            _ => crate::grow_stack(|| self.show(f)),
        }
    }
}

impl Value {
    fn show(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Literal::*;
        use fmt::Display;
        match self {
            Self::Data(d) => match &d.spec {
                shiki_syntax::Numeric::Complex(unit) => {
                    write!(f, "Complex({}, {})", d.values[0], d.values[1])?;
                    if let Some(d) = unit {
                        write!(f, " {d}")?;
                    }
                    Ok(())
                }
                shiki_syntax::Numeric::Quantity(unit) => {
                    write_magnitude(f, d.values[0])?;
                    // A ratio of like quantities is a plain number.
                    if unit.exponents == [0; 7] {
                        Ok(())
                    } else {
                        write!(f, " {unit}")
                    }
                }
                shiki_syntax::Numeric::Tensor(dt, _) if *dt != shiki_syntax::Dtype::F64 => {
                    let values: Vec<f64> = d.values.iter().map(|x| dt.shortest(*x)).collect();
                    write!(f, "{} {values:?}", d.spec)
                }
                ty => write!(f, "{ty} {:?}", d.values),
            },
            Self::Tracked(x, _) => x.fmt(f),
            Self::Lit(l) => match l {
                Unit => f.write_str("()"),
                Int(i) => i.fmt(f),
                Fixed(n) => n.fmt(f),
                Narrow(dt, n) => dt.shortest(*n).fmt(f),
                Float(n) => n.fmt(f),
                Bool(b) => b.fmt(f),
                String(s) => s.fmt(f),
                Char(c) => c.fmt(f),
            },
            Self::Handle(name, _) => write!(f, "<{name}>"),
            // A view shows as the array or string it reads (ADR 0252).
            Self::StrView(v) => f.write_str(v.as_str()),
            Self::Slice(w, _) => {
                f.write_str("[")?;
                for (i, v) in w.items().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    Nested(&v).fmt(f)?;
                }
                f.write_str("]")
            }
            Self::Closure(..) | Self::NamedFn(_) => f.write_str("<function>"),
            Self::Cell(_) => f.write_str("<Cell>"),
            Self::Iterator(..) => f.write_str("<iterator>"),
            Self::Queue(queue, depth) => {
                f.write_str(if queue.is_heap() {
                    "BinaryHeap"
                } else {
                    "Deque"
                })?;
                Self::Array(queue.items().into(), *depth).fmt(f)
            }
            Self::Soa(soa, _) => {
                f.write_str("Soa[")?;
                for i in 0..soa.len() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    // A row is shallower than its Soa, so it fits the limit.
                    soa.row(i, Span::default())
                        .map_err(|_| fmt::Error)?
                        .fmt(f)?;
                }
                f.write_str("]")
            }
            Self::Map(m, _) => {
                f.write_str("Map{")?;
                for (i, (k, v)) in m.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {}", Nested(&k.value()), Nested(v))?;
                }
                f.write_str("}")
            }
            Self::Set(s) => {
                f.write_str("Set{")?;
                for (i, k) in s.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    Nested(&k.value()).fmt(f)?;
                }
                f.write_str("}")
            }
            Self::EnumSet(s) => {
                f.write_str("EnumSet{")?;
                for (i, idx) in s.iter_indices().into_iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    f.write_str(shiki_syntax::variant_name(&s.layout.variants[idx]))?;
                }
                f.write_str("}")
            }
            Self::EnumMap(m, _) => {
                f.write_str("EnumMap{")?;
                for (i, (tag, v)) in m.layout.variants.iter().zip(&m.values).enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}: {}", shiki_syntax::variant_name(tag), Nested(v))?;
                }
                f.write_str("}")
            }
            Self::Array(xs, _) => {
                f.write_str("[")?;
                match xs {
                    crate::array::Buffer::Bytes(d) => {
                        for (i, b) in d.bytes().iter().enumerate() {
                            if i > 0 {
                                f.write_str(", ")?;
                            }
                            b.fmt(f)?;
                        }
                    }
                    crate::array::Buffer::Packed(p) => {
                        for (i, &w) in p.data.iter().enumerate() {
                            if i > 0 {
                                f.write_str(", ")?;
                            }
                            match p.kind {
                                crate::array::Kind::Int => (w as i64).fmt(f)?,
                                crate::array::Kind::Float => f64::from_bits(w).fmt(f)?,
                                crate::array::Kind::Bool => (w != 0).fmt(f)?,
                                crate::array::Kind::Char => {
                                    let c = char::from_u32(w as u32).unwrap();
                                    Nested(&Self::Lit(Char(c))).fmt(f)?;
                                }
                            }
                        }
                    }
                    crate::array::Buffer::Values(vs) => {
                        for (i, v) in vs.iter().enumerate() {
                            if i > 0 {
                                f.write_str(", ")?;
                            }
                            Nested(v).fmt(f)?;
                        }
                    }
                    crate::array::Buffer::Dense(p) => {
                        for i in 0..p.len() {
                            if i > 0 {
                                f.write_str(", ")?;
                            }
                            match &p.lanes {
                                crate::array::Lanes::Complex(v) => {
                                    write!(f, "Complex({}, {})", v[i][0], v[i][1])?
                                }
                                crate::array::Lanes::F32(_) => Nested(&p.item(i)).fmt(f)?,
                            }
                        }
                    }
                    crate::array::Buffer::Nullable(n) => {
                        for i in 0..n.len() {
                            if i > 0 {
                                f.write_str(", ")?;
                            }
                            Nested(&n.item(i)).fmt(f)?;
                        }
                    }
                }
                f.write_str("]")
            }
            Self::Variant(Tag(TagText::Named(tag)), args, _) => {
                f.write_str(shiki_syntax::variant_name(&tag.name))?;
                if tag.fields.is_empty() {
                    return f.write_str(" {}");
                }
                f.write_str(" { ")?;
                for (i, (slot, name)) in tag.fields.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{name}: {}", Nested(&args[*slot]))?;
                }
                f.write_str(" }")
            }
            // A struct-like variant shows its hidden payload struct
            // `E@V` as `V { .. }` (ADR 0120).
            Self::Variant(_, args, _) if matches!(&args[..], [Self::Record(name, _, _)] if !name.starts_with(QUANTITY) && !name.starts_with(QUANTITY_F32) && name.rsplit("::").next().unwrap().contains('@')) => {
                args[0].fmt(f)
            }
            Self::Variant(tag, args, _) => {
                if tag != shiki_syntax::TUPLE {
                    f.write_str(shiki_syntax::variant_name(tag))?;
                }
                if !args.is_empty() {
                    f.write_str("(")?;
                    for (i, v) in args.iter().enumerate() {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        Nested(v).fmt(f)?;
                    }
                    f.write_str(")")?;
                }
                Ok(())
            }
            // Exact numbers print as numbers: 12345, 3/4, 12.34.
            Self::Record(name, fields, _) if exact_kind(name).is_some() => {
                f.write_str(exact_text(fields))
            }
            Self::Record(name, fields, _)
                if matches!(
                    name.as_ref(),
                    "<prelude>::WgDeque" | "std::wasmgc_prelude::WgDeque"
                ) =>
            {
                f.write_str("Deque[")?;
                let root = &fields["root"];
                if let Self::Variant(_, args, _) = root
                    && let [_, Self::Lit(Literal::Int(n)), _, _] = &args[..]
                {
                    for i in 0..*n {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        let mut t = root;
                        let mut k = i;
                        while let Self::Variant(_, node, _) = t {
                            if k == 0 {
                                write!(f, "{}", Nested(&node[0]))?;
                                break;
                            }
                            t = &node[if k % 2 == 1 { 2 } else { 3 }];
                            k = (k - 1) / 2;
                        }
                    }
                }
                f.write_str("]")
            }
            // The Core prelude keeps a Map or a Set in a balanced tree.
            Self::Record(name, fields, _) if let Some(root) = tree_root(name, fields) => {
                let map = name.ends_with("WgMap");
                f.write_str(if map {
                    "Map{"
                } else if name.ends_with("WgEnumSet") {
                    "EnumSet{"
                } else {
                    "Set{"
                })?;
                for (i, (key, value)) in tree_entries(root).enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{}", Nested(key))?;
                    if map {
                        write!(f, ": {}", Nested(value))?;
                    }
                }
                f.write_str("}")
            }
            Self::Record(name, fields, _) if name.as_ref() == "<prelude>::WgEnumMap" => {
                f.write_str("EnumMap{")?;
                if let (Self::Array(keys, _), Self::Array(items, _)) =
                    (&fields["keys"], &fields["items"])
                {
                    for i in 0..keys.len() {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        write!(f, "{}: {}", Nested(&keys.item(i)), Nested(&items.item(i)))?;
                    }
                }
                f.write_str("}")
            }
            // The Core prelude's iterator holds a closure and its position.
            Self::Record(name, ..)
                if matches!(
                    name.as_ref(),
                    "<prelude>::WgIter" | "std::wasmgc_prelude::WgIter"
                ) =>
            {
                f.write_str("<iterator>")
            }
            Self::Record(name, fields, _) => {
                // Core represents a quantity by its SI value and a unit label (ADR 0288).
                if let Some(unit) = name.strip_prefix(QUANTITY)
                    && let Some(x) = fields.get("value").and_then(Self::float)
                {
                    write_magnitude(f, x)?;
                    if !unit.is_empty() {
                        write!(f, " {unit}")?;
                    }
                    return Ok(());
                }
                if let Some(unit) = name.strip_prefix(QUANTITY_F32)
                    && let Some(Self::Lit(Literal::Narrow(dt, x))) = fields.get("value")
                {
                    write_magnitude(f, dt.shortest(*x))?;
                    if !unit.is_empty() {
                        write!(f, " {unit}")?;
                    }
                    return Ok(());
                }
                if name.as_ref() == "@ComplexQuantity"
                    && let Some(Self::Record(rn, rf, _)) = fields.get("0")
                    && let Some(Self::Record(_, imf, _)) = fields.get("1")
                    && let Some(unit) = rn.strip_prefix(QUANTITY)
                    && let Some(re) = rf.get("value").and_then(Self::float)
                    && let Some(im) = imf.get("value").and_then(Self::float)
                {
                    write!(f, "Complex({re}, {im})")?;
                    if !unit.is_empty() {
                        write!(f, " {unit}")?;
                    }
                    return Ok(());
                }
                let name = name.rsplit("::").next().unwrap();
                let name = name.rsplit('@').next().unwrap();
                // A newtype shows as its constructor call: `Id(3)` (ADR 0124).
                if let Some(inner) = fields.get("@inner")
                    && fields.len() == 1
                {
                    return write!(f, "{name}({})", Nested(inner));
                }
                if fields.is_empty() {
                    return write!(f, "{name} {{}}");
                }
                // A tuple struct shows as its constructor call: `P(1, 2)` (#216).
                if fields.contains_key("0") {
                    write!(f, "{name}(")?;
                    for i in 0..fields.len() {
                        if i != 0 {
                            f.write_str(", ")?;
                        }
                        Nested(&fields[&i.to_string()]).fmt(f)?;
                    }
                    return f.write_str(")");
                }
                write!(f, "{name} {{ ")?;
                for (i, (key, value)) in fields.written().enumerate() {
                    if i != 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{key}: {}", Nested(value))?;
                }
                f.write_str(" }")
            }
        }
    }
}

/// The bridge and the Rust frontend use different names for the linked prelude.
/// A user module can shadow the prelude, so also check the record layout.
fn tree_root<'a>(name: &str, fields: &'a Fields) -> Option<&'a Value> {
    if fields.len() != 1
        || !matches!(
            name,
            "<prelude>::WgMap"
                | "std::wasmgc_prelude::WgMap"
                | "<prelude>::WgSet"
                | "std::wasmgc_prelude::WgSet"
                | "<prelude>::WgEnumSet"
        )
    {
        return None;
    }
    let root @ Value::Variant(tag, args, _) = fields.get("root")? else {
        return None;
    };
    match (tag.as_str(), args.len()) {
        ("WgEmpty" | "<prelude>::WgEmpty" | "std::wasmgc_prelude::WgEmpty", 0)
        | ("WgNode" | "<prelude>::WgNode" | "std::wasmgc_prelude::WgNode", 6) => Some(root),
        _ => None,
    }
}

/// Walk WgNode(height, size, key, value, left, right) in key order. Comparing
/// these streams ignores AVL shape, short-circuits on the first difference
/// and uses only O(height) space. Nested keys and values use Value equality.
fn tree_entries(mut tree: &Value) -> impl Iterator<Item = (&Value, &Value)> {
    let mut stack = Vec::new();
    std::iter::from_fn(move || {
        while let Value::Variant(_, args, _) = tree
            && let [_, _, key, value, left, right] = &args[..]
        {
            stack.push((key, value, right));
            tree = left;
        }
        let (key, value, right) = stack.pop()?;
        tree = right;
        Some((key, value))
    })
}

fn overflow(span: Span) -> Diagnostic {
    Diagnostic::new("SHK-R001", span, "integer overflow")
}

/// Nesting depth of a compound value before `SHK-R005` (ADR 0117). Native
/// programs run on a thread whose stack holds this depth. A WASI module
/// keeps its linear-memory stack small for its hosts, which holds 10,000
/// levels (ADR 0153); the browser build keeps the smaller limit its fixed
/// WebAssembly stack allows.
#[cfg(not(target_family = "wasm"))]
pub const VALUE_DEPTH_LIMIT: usize = 100_000;
#[cfg(target_os = "wasi")]
pub const VALUE_DEPTH_LIMIT: usize = 10_000;
#[cfg(all(target_family = "wasm", not(target_os = "wasi")))]
pub const VALUE_DEPTH_LIMIT: usize = 512;
impl Value {
    #[inline]
    pub fn shallow_depth(&self) -> usize {
        match self {
            Self::Lit(_) | Self::Tracked(..) | Self::NamedFn(_) | Self::Data(_) => 0,
            Self::StrView(_) => 0,
            Self::Slice(_, d) => *d,
            Self::Queue(_, d)
            | Self::Soa(_, d)
            | Self::Array(_, d)
            | Self::Closure(_, _, d)
            | Self::Iterator(_, d) => *d,
            Self::Handle(..) => 0,
            Self::Set(_) | Self::EnumSet(_) | Self::Cell(_) => 1,
            Self::Map(_, d)
            | Self::EnumMap(_, d)
            | Self::Record(_, _, d)
            | Self::Variant(_, _, d) => *d,
        }
    }

    // Iterative Shiki code can construct arbitrarily deep values. Bound recursive
    // equality, formatting and drop independently of the function call stack.
    #[inline]
    pub fn depth<'a>(children: impl Iterator<Item = &'a Value>, span: Span) -> Fallible<usize> {
        Self::aggregate_depth(children, span, 1)
    }

    fn aggregate_depth<'a>(
        children: impl Iterator<Item = &'a Value>,
        span: Span,
        levels: usize,
    ) -> Fallible<usize> {
        let depth = levels + children.map(Self::shallow_depth).max().unwrap_or(0);
        if depth > VALUE_DEPTH_LIMIT {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "value depth limit exceeded",
            ));
        }
        Ok(depth)
    }

    pub fn packed_ints(values: Vec<i64>) -> Self {
        let data = values.into_iter().map(|v| v as u64).collect();
        Self::Array(
            crate::array::Buffer::packed(crate::array::Kind::Int, data),
            1,
        )
    }

    pub fn packed_floats(values: Vec<f64>) -> Self {
        let data = values.into_iter().map(f64::to_bits).collect();
        Self::Array(
            crate::array::Buffer::packed(crate::array::Kind::Float, data),
            1,
        )
    }

    /// Octets as an `Array[Int]` of words, the layout that compiled loops
    /// index and that `extend` grows in place.
    pub fn packed_bytes(bytes: &[u8]) -> Self {
        let data = bytes.iter().map(|&b| u64::from(b)).collect();
        Self::Array(
            crate::array::Buffer::packed(crate::array::Kind::Int, data),
            1,
        )
    }

    #[inline]
    pub fn array_bounds(&self, i: i64, span: Span) -> Fallible<usize> {
        let len = match self {
            Self::Array(xs, _) => xs.len(),
            Self::Soa(soa, _) => soa.len(),
            _ => unreachable!("checked array"),
        };
        crate::array::offset(i, len, span)
    }

    /// `xs = xs.push(row)` on a struct of arrays the variable owns: each
    /// column grows in place unless another value shares it (ADR 0109).
    pub fn soa_push_in_place(&mut self, row: Value, span: Span) -> Fallible<()> {
        let Self::Soa(soa, depth) = self else {
            unreachable!("checked Soa")
        };
        let soa = Arc::make_mut(soa);
        soa.push(row, span)?;
        *depth = soa.depth(span)?;
        Ok(())
    }

    /// `xs = xs.push(v)`, `xs.concat(ys)` or `xs.extend(ys)` on the variable's
    /// own storage: appends in place when the array is not shared, so building
    /// an array item by item is linear rather than quadratic.
    pub fn grow_in_place(&mut self, op: &str, arg: Value, span: Span) -> Fallible<()> {
        let Self::Array(buffer, depth) = self else {
            unreachable!("checked array")
        };
        match (op, arg) {
            ("push", item) => {
                let item_depth = Self::depth(std::iter::once(&item), span)?;
                buffer.push(item);
                *depth = (*depth).max(item_depth);
            }
            // Both arrays already respect the depth limit.
            (_, Self::Array(other, other_depth)) => {
                *depth = (*depth).max(other_depth);
                buffer.extend(&other);
            }
            _ => unreachable!("checked concat argument"),
        }
        Ok(())
    }

    /// Join checked arrays with one allocation (ADR 0359). The result is as
    /// deep as its deepest part, so it needs no depth check.
    pub fn join_arrays(parts: Vec<Value>) -> Value {
        let mut deepest = 0;
        let buffers = parts
            .into_iter()
            .map(|part| {
                let Self::Array(buffer, depth) = part else {
                    unreachable!("checked concat argument")
                };
                deepest = deepest.max(depth);
                buffer
            })
            .collect();
        Self::Array(crate::array::Buffer::join(buffers), deepest)
    }

    /// `xs = xs.insert(i, v)` on the variable's own storage (ADR 0127): the
    /// buffer is copied only when another value shares it, so appending at
    /// the end in a loop is amortized O(1). The array is unchanged when the
    /// index is out of bounds.
    pub fn insert_in_place(&mut self, index: &Value, item: Value, span: Span) -> Fallible<()> {
        let Self::Array(buffer, depth) = self else {
            unreachable!("checked array")
        };
        let len = buffer.len();
        let i = index.integer();
        let at = usize::try_from(i)
            .ok()
            .filter(|&j| j <= len)
            .ok_or_else(|| {
                Diagnostic::new(
                    "SHK-R007",
                    span,
                    format!("index {i} out of bounds for length {len}"),
                )
            })?;
        let item_depth = Self::depth(std::iter::once(&item), span)?;
        buffer.insert(at, item);
        *depth = (*depth).max(item_depth);
        Ok(())
    }

    /// `m = m.insert(k, v)` on the variable's own storage: `Arc::make_mut`
    /// copies only when another value shares the map, so a loop of updates is
    /// linear and earlier snapshots keep their contents.
    ///
    /// The depth stays a conservative upper bound: overwriting or removing
    /// the deepest value never rescans the remaining values, which would make
    /// each update O(n) for maps of nested values. The bound only guards the
    /// recursion limit, and equality ignores it.
    pub fn map_insert_in_place(&mut self, key: Value, val: Value, span: Span) -> Fallible<()> {
        let Self::Map(map, depth) = self else {
            unreachable!("checked map")
        };
        let sd = val.shallow_depth();
        if sd > 0 {
            let val_depth = sd + 1;
            if val_depth > VALUE_DEPTH_LIMIT {
                return Err(Diagnostic::new(
                    "SHK-R005",
                    span,
                    "value depth limit exceeded",
                ));
            }
            *depth = (*depth).max(val_depth);
        }
        Arc::make_mut(map).insert(Key::into_key(key), val);
        Ok(())
    }

    /// `m = m.remove(k)` in place; see [`Self::map_insert_in_place`].
    pub fn map_remove_in_place(&mut self, key: Value, _span: Span) -> Fallible<()> {
        let Self::Map(map, _) = self else {
            unreachable!("checked map")
        };
        let k = Key::into_key(key);
        // Avoid copying a shared map when the key is absent.
        if map.contains_key(&k) {
            Arc::make_mut(map).remove(&k);
        }
        Ok(())
    }

    /// `s = s.insert(k)` or `s = s.remove(k)` in place; copies only a shared set.
    pub fn set_mutate_in_place(&mut self, op: &str, key: Value) {
        let Self::Set(set) = self else {
            unreachable!("checked set")
        };
        let k = Key::into_key(key);
        // A no-op update leaves a shared set shared instead of copying it.
        if op == "insert" {
            if !set.contains(&k) {
                Arc::make_mut(set).insert(k);
            }
        } else if set.contains(&k) {
            Arc::make_mut(set).remove(&k);
        }
    }

    /// `s = s.insert(e)` or `s = s.remove(e)` in place on an `EnumSet`.
    pub fn enum_set_mutate_in_place(&mut self, op: &str, key: Value) {
        let Self::EnumSet(set) = self else {
            unreachable!("checked enum set")
        };
        let Value::Variant(tag, _, _) = key else {
            unreachable!("checked enum key")
        };
        let idx = set.layout.ordinal(&tag);
        if op == "insert" {
            if !set.has_bit(idx) {
                Arc::make_mut(set).set_bit(idx);
            }
        } else if set.has_bit(idx) {
            Arc::make_mut(set).clear_bit(idx);
        }
    }

    /// Construct an `EnumMap` with verified nesting depth.
    pub fn enum_map(layout: Arc<EnumLayout>, values: Vec<Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(values.iter(), span)?;
        Ok(Self::EnumMap(Arc::new(EnumMap { layout, values }), depth))
    }

    /// `m = m.set(e, v)` / `m = m.with(e, v)` / `m[e] = v` in place (COW).
    pub fn enum_map_set_in_place(&mut self, key: Value, val: Value, span: Span) -> Fallible<()> {
        let Value::Variant(tag, _, _) = key else {
            unreachable!("checked enum key")
        };
        self.enum_map_set_tag(&tag, val, span)
    }

    pub fn enum_map_set_tag(&mut self, tag: &str, val: Value, span: Span) -> Fallible<()> {
        let Self::EnumMap(map, depth) = self else {
            unreachable!("checked enum map")
        };
        let idx = map.layout.ordinal(tag);
        let val_depth = Self::depth(std::iter::once(&val), span)?;
        let m = Arc::make_mut(map);
        let old = std::mem::replace(&mut m.values[idx], val);
        if *depth == 1 || val_depth >= *depth {
            *depth = (*depth).max(val_depth);
        } else if 1 + old.shallow_depth() == *depth {
            *depth = Self::depth(m.values.iter(), span)?;
        }
        Ok(())
    }

    /// Unified indexing for `Array[T]` (by `Int`), `Soa[T]` (by `Int`), and `EnumMap[E, T]` (by unit enum `E`).
    pub fn index(&self, key: &Value, span: Span) -> Fallible<Value> {
        match self {
            Self::Array(..) | Self::Soa(..) | Self::Slice(..) | Self::StrView(_) => {
                self.at(key.integer(), span)
            }
            Self::EnumMap(m, _) => Ok(m.get_value(key)),
            _ => unreachable!("checked indexable"),
        }
    }

    /// Consuming index read for `a[i]` and `m[e]`, moving the element out
    /// when an array is uniquely owned (ADR 0105).
    pub fn into_index(self, key: &Value, span: Span) -> Fallible<Value> {
        match self {
            Self::Array(..) => self.into_item(key.integer(), span),
            Self::Soa(..) | Self::Slice(..) | Self::StrView(_) => self.at(key.integer(), span),
            Self::EnumMap(m, _) => Ok(m.get_value(key)),
            _ => unreachable!("checked indexable"),
        }
    }

    /// Bounds check before RHS evaluation for `a[i] = v` or `m[e] = v`.
    pub fn check_index(&self, key: &Value, span: Span) -> Fallible<()> {
        match self {
            Self::Array(..) | Self::Soa(..) => {
                self.array_bounds(key.integer(), span)?;
                Ok(())
            }
            Self::EnumMap(..) => Ok(()),
            _ => unreachable!("checked indexable"),
        }
    }

    /// Unified element write for `a[i] = v` and `m[e] = v`.
    pub fn replace_index(&mut self, key: Value, item: Value, span: Span) -> Fallible<()> {
        match self {
            Self::Array(..) | Self::Soa(..) => self.replace_item(key.integer(), item, span),
            Self::EnumMap(..) => self.enum_map_set_in_place(key, item, span),
            _ => unreachable!("checked indexable"),
        }
    }

    pub fn string_append_in_place(&mut self, rhs: Value) {
        let (Self::Lit(Literal::String(dst)), Self::Lit(Literal::String(src))) = (self, rhs) else {
            unreachable!("checked string")
        };
        dst.push_str(&src);
    }

    pub(crate) fn queue_push_in_place<M: crate::operations::Operations>(
        &mut self,
        vm: &mut M,
        op: &str,
        item: Value,
        span: Span,
    ) -> Result<(), M::Error> {
        let Self::Queue(queue, depth) = self else {
            unreachable!("checked queue")
        };
        let q = Arc::make_mut(queue);
        q.push_in_place(vm, item, op == "push_front", span)?;
        *depth = q.depth();
        Ok(())
    }

    /// The index can become invalid if the RHS replaces the array.
    pub fn replace_item(&mut self, i: i64, item: Value, span: Span) -> Fallible<()> {
        if let Self::Soa(soa, depth) = self {
            let soa = Arc::make_mut(soa);
            soa.set_row(i, item, span)?;
            *depth = soa.depth(span)?;
            return Ok(());
        }
        let Self::Array(xs, depth) = self else {
            unreachable!("checked array")
        };
        let j = crate::array::offset(i, xs.len(), span)?;
        let item_depth = Self::depth(std::iter::once(&item), span)?;
        let old = xs.replace(j, item);
        if *depth == 1 || item_depth >= *depth {
            *depth = (*depth).max(item_depth);
        } else if 1 + old.shallow_depth() == *depth {
            *depth = Self::depth(xs.iter(), span)?;
        }
        Ok(())
    }

    pub fn array(items: Vec<Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(items.iter(), span)?;
        Ok(Self::Array(items.into(), depth))
    }

    /// The part of this value reached through `path`, checking every index.
    /// A row of a struct of arrays is assembled, so it is owned.
    fn reach(&self, path: &[Step<'_>]) -> Fallible<std::borrow::Cow<'_, Value>> {
        use std::borrow::Cow;
        let mut current = Cow::Borrowed(self);
        for step in path {
            current = match (step, current) {
                (Step::Field(name), Cow::Borrowed(Self::Record(_, fields, _))) => {
                    Cow::Borrowed(&fields[*name])
                }
                (Step::Field(name), Cow::Borrowed(Self::Variant(tag, fields, _)))
                    if tag == shiki_syntax::TUPLE =>
                {
                    Cow::Borrowed(&fields[tuple_slot(name)])
                }
                (Step::EnumKey(tag), Cow::Borrowed(Self::EnumMap(m, _))) => {
                    Cow::Borrowed(&m.values[m.layout.ordinal(tag)])
                }
                (
                    Step::Index(i, span),
                    Cow::Borrowed(Self::Array(crate::array::Buffer::Values(xs), _)),
                ) => Cow::Borrowed(&xs[crate::array::offset(*i, xs.len(), *span)?]),
                (step, Cow::Borrowed(Self::Soa(soa, _))) => soa.read_step(step)?,
                (step, Cow::Owned(value)) => {
                    Cow::Owned(value.reach(std::slice::from_ref(step))?.into_owned())
                }
                // Packed elements are scalars, which have no projections.
                _ => unreachable!("checked place"),
            };
        }
        Ok(current)
    }

    /// Trap if the last index of `path` is out of bounds. An assignment
    /// checks each index as soon as it is evaluated, before the RHS runs.
    pub fn check_place(&self, path: &[Step<'_>]) -> Fallible<()> {
        if let Some((Step::Index(i, span), prefix)) = path.split_last() {
            self.reach(prefix)?.array_bounds(*i, *span)?;
        }
        Ok(())
    }

    /// The current value at `path`, read by a compound assignment.
    pub fn read_place(&self, path: &[Step<'_>]) -> Fallible<Value> {
        let Some((last, prefix)) = path.split_last() else {
            return Ok(self.clone());
        };
        let container = self.reach(prefix)?;
        match last {
            Step::Field(name) => Ok(container.field(name)),
            Step::Index(i, span) => container.at(*i, *span),
            Step::EnumKey(tag) => {
                let Self::EnumMap(m, _) = &*container else {
                    unreachable!("checked enum map")
                };
                Ok(m.get_tag(tag))
            }
        }
    }

    /// Replace the part of this value at `path`. Each container on the way is
    /// copied only if it is shared, so aliases and snapshots keep their
    /// contents and a uniquely owned value is updated in place. Indices are
    /// checked again, before the write, because the RHS may have replaced
    /// the variable.
    pub fn assign_place(&mut self, path: &[Step<'_>], item: Value, span: Span) -> Fallible<()> {
        // The item gains one level per projection. Below this bound no
        // container on the path can exceed the limit.
        if item.shallow_depth() + path.len() > VALUE_DEPTH_LIMIT {
            return Err(Diagnostic::new(
                "SHK-R005",
                span,
                "value depth limit exceeded",
            ));
        }
        self.write_place(path, item, span)
    }

    pub(crate) fn write_place(
        &mut self,
        path: &[Step<'_>],
        item: Value,
        span: Span,
    ) -> Fallible<()> {
        let Some((first, rest)) = path.split_first() else {
            *self = item;
            return Ok(());
        };
        match (first, self) {
            (_, Self::Soa(soa, depth)) => {
                let soa = Arc::make_mut(soa);
                soa.write_place(path, item, span)?;
                *depth = soa.depth(span)?;
            }
            (Step::Field(name), Self::Record(_, fields, depth)) => {
                let fields = Arc::make_mut(fields);
                let slot = fields.get_mut(name).expect("checked field");
                slot.write_place(rest, item, span)?;
                *depth = Self::depth(fields.values(), span)?;
            }
            (Step::Field(name), Self::Variant(tag, fields, depth))
                if tag == shiki_syntax::TUPLE =>
            {
                let fields = Arc::make_mut(fields);
                fields[tuple_slot(name)].write_place(rest, item, span)?;
                *depth = Self::depth(fields.iter(), span)?;
            }
            (Step::Index(i, at), this @ Self::Array(..)) if rest.is_empty() => {
                this.replace_item(*i, item, *at)?;
            }
            (Step::Index(i, at), Self::Array(crate::array::Buffer::Values(xs), depth)) => {
                let j = crate::array::offset(*i, xs.len(), *at)?;
                let xs = Arc::make_mut(xs);
                let before = xs[j].shallow_depth();
                xs[j].write_place(rest, item, span)?;
                let after = xs[j].shallow_depth();
                // Rescan the siblings only when the deepest element got
                // shallower; an update at the same depth is O(1).
                if after >= *depth {
                    *depth = after + 1;
                } else if after < before && before + 1 == *depth {
                    *depth = Self::depth(xs.iter(), span)?;
                }
            }
            (Step::EnumKey(tag), this @ Self::EnumMap(..)) if rest.is_empty() => {
                this.enum_map_set_tag(tag, item, span)?;
            }
            (Step::EnumKey(tag), Self::EnumMap(map, depth)) => {
                let idx = map.layout.ordinal(tag);
                let m = Arc::make_mut(map);
                let before = m.values[idx].shallow_depth();
                m.values[idx].write_place(rest, item, span)?;
                let after = m.values[idx].shallow_depth();
                if after >= *depth {
                    *depth = after + 1;
                } else if after < before && before + 1 == *depth {
                    *depth = Self::depth(m.values.iter(), span)?;
                }
            }
            _ => unreachable!("checked place"),
        }
        Ok(())
    }

    /// `x.f[i] = x.f[i].push(v)` (ADR 0105): run `update` on the part of
    /// this value at `path` where it is stored. Like [`Self::assign_place`],
    /// each container on the way is copied only if it is shared, so the part
    /// itself is uniquely owned exactly when the variable is. The update
    /// must leave the part unchanged when it fails.
    pub fn modify_place<E: From<Diagnostic>, F: FnOnce(&mut Value) -> Result<(), E>>(
        &mut self,
        path: &[Step<'_>],
        span: Span,
        update: F,
    ) -> Result<(), E> {
        let Some((first, rest)) = path.split_first() else {
            return update(self);
        };
        match (first, self) {
            (Step::Field(name), Self::Record(_, fields, depth)) => {
                let fields = Arc::make_mut(fields);
                let slot = fields.get_mut(name).expect("checked field");
                slot.modify_place(rest, span, update)?;
                *depth = Self::depth(fields.values(), span)?;
            }
            (Step::Field(name), Self::Variant(tag, fields, depth))
                if tag == shiki_syntax::TUPLE =>
            {
                let fields = Arc::make_mut(fields);
                fields[tuple_slot(name)].modify_place(rest, span, update)?;
                *depth = Self::depth(fields.iter(), span)?;
            }
            (Step::Index(i, at), Self::Array(crate::array::Buffer::Values(xs), depth)) => {
                let j = crate::array::offset(*i, xs.len(), *at)?;
                let xs = Arc::make_mut(xs);
                let before = xs[j].shallow_depth();
                xs[j].modify_place(rest, span, update)?;
                let after = xs[j].shallow_depth();
                if after >= *depth {
                    *depth = Self::depth(std::iter::once(&xs[j]), span)?;
                } else if after < before && before + 1 == *depth {
                    *depth = Self::depth(xs.iter(), span)?;
                }
            }
            _ => unreachable!("checked place"),
        }
        Ok(())
    }

    /// The part of this value at `path`, if every step reaches a record
    /// field or a boxed array element.
    pub fn part(&self, path: &[Step<'_>]) -> Option<&Value> {
        let mut current = self;
        for step in path {
            current = match (step, current) {
                (Step::Field(name), Self::Record(_, fields, _)) => fields.get(name)?,
                (Step::Field(name), Self::Variant(tag, fields, _))
                    if tag == shiki_syntax::TUPLE =>
                {
                    fields.get(name.parse::<usize>().ok()?)?
                }
                (Step::Index(i, span), Self::Array(crate::array::Buffer::Values(xs), _)) => {
                    &xs[crate::array::offset(*i, xs.len(), *span).ok()?]
                }
                _ => return None,
            };
        }
        Some(current)
    }

    /// Whether [`Self::update_in_place`] implements `op` with `args`
    /// arguments on this value.
    pub fn updates_in_place(&self, op: &str, args: usize) -> bool {
        matches!(
            (self, op, args),
            (Self::Array(..), "push" | "concat" | "extend", 1)
                | (Self::Array(..), "insert", 2)
                | (Self::Map(..), "insert", 2)
                | (Self::Map(..), "remove", 1)
                | (Self::Set(_), "insert" | "remove", 1)
                | (Self::Queue(..), "push" | "push_front" | "push_back", 1)
        )
    }

    /// The consuming builtin `op` on this value's own storage, copied only
    /// if shared (ADR 0105). The value is unchanged when the update fails.
    pub(crate) fn update_in_place<M: crate::operations::Operations>(
        &mut self,
        vm: &mut M,
        op: &str,
        mut args: Vec<Value>,
        span: Span,
    ) -> Result<(), M::Error> {
        let arg = args.pop().unwrap();
        match (&*self, op) {
            (Self::Array(..), "insert") => {
                let index = args.pop().unwrap();
                self.insert_in_place(&index, arg, span)?;
            }
            (Self::Array(..), _) => self.grow_in_place(op, arg, span)?,
            (Self::Map(..), "insert") => {
                let key = args.pop().unwrap();
                self.map_insert_in_place(key, arg, span)?;
            }
            (Self::Map(..), _) => self.map_remove_in_place(arg, span)?,
            (Self::Set(_), _) => self.set_mutate_in_place(op, arg),
            (Self::Queue(..), _) => self.queue_push_in_place(vm, op, arg, span)?,
            _ => unreachable!("checked update"),
        }
        Ok(())
    }

    /// `S { f: v, ..base }` on the evaluated base. A uniquely owned base is
    /// updated in place; a shared one is copied once.
    pub fn update_record<K: AsRef<str>>(
        self,
        fields: Vec<(K, Value)>,
        span: Span,
    ) -> Fallible<Value> {
        let Self::Record(name, mut map, _) = self else {
            unreachable!("checked record")
        };
        // The fields are the record's own (checked), so an update replaces
        // a value in place without allocating its name.
        let entries = Arc::make_mut(&mut map);
        for (field, value) in fields {
            match entries.get_mut(field.as_ref()) {
                Some(slot) => *slot = value,
                None => {
                    entries.insert(field.as_ref().to_owned(), value);
                }
            }
        }
        let depth = Self::depth(entries.values(), span)?;
        Ok(Self::Record(name, map, depth))
    }

    pub fn pipeline(&self) -> (Arc<Pipeline>, usize) {
        match self {
            Self::Queue(queue, d) if queue.is_heap() => {
                (Source::Heap(queue.clone()).pipeline(), *d)
            }
            Self::Queue(queue, d) => (Source::Array(queue.items().into()).pipeline(), *d),
            Self::Array(xs, d) => (Source::Array(xs.clone()).pipeline(), *d),
            // Rows of a struct of arrays are reassembled for iteration.
            Self::Soa(soa, d) => {
                let rows = soa.rows(Span::default()).expect("rows fit the depth limit");
                (Source::Array(rows.into()).pipeline(), *d)
            }
            Self::Map(map, d) => (Source::Keys(map.clone()).pipeline(), *d),
            Self::Set(keys) => (Source::Set(keys.clone()).pipeline(), 1),
            Self::EnumSet(set) => (Source::EnumSet(set.clone()).pipeline(), 1),
            Self::EnumMap(map, d) => (Source::EnumMapKeys(map.clone()).pipeline(), *d),
            Self::Iterator(p, d) => (p.clone(), *d),
            Self::Slice(w, d) => (Source::Window(w.clone()).pipeline(), *d),
            Self::StrView(v) => (Source::Text(v.clone()).pipeline(), 1),
            _ => unreachable!("checked iterable"),
        }
    }

    pub fn field(&self, key: &str) -> Self {
        match self {
            Self::Record(_, map, _) => map[key].clone(),
            Self::Soa(soa, _) => soa.column(key),
            Self::Variant(tag, fields, _) if tag == shiki_syntax::TUPLE => {
                fields[key.parse::<usize>().unwrap()].clone()
            }
            _ => unreachable!("checked field"),
        }
    }

    /// `p.f` at the last use of `p` (ADR 0105): a uniquely owned record or
    /// tuple gives up the field instead of sharing it with a value that is
    /// about to be dropped.
    pub fn into_field(self, key: &str) -> Self {
        match self {
            Self::Record(_, mut map, _) => match Arc::get_mut(&mut map) {
                Some(fields) => std::mem::replace(
                    fields.get_mut(key).expect("checked field"),
                    Self::Lit(Literal::Unit),
                ),
                None => map[key].clone(),
            },
            Self::Variant(tag, mut fields, _) if tag == shiki_syntax::TUPLE => {
                let i = key.parse::<usize>().unwrap();
                match Arc::get_mut(&mut fields) {
                    Some(items) => std::mem::replace(&mut items[i], Self::Lit(Literal::Unit)),
                    None => fields[i].clone(),
                }
            }
            other => other.field(key),
        }
    }

    /// `p.f` where the read is the last use of the field but not of `p`
    /// (ADR 0228): a uniquely owned record or tuple gives up the field and
    /// keeps a placeholder until the field is assigned or replaced; a shared
    /// one keeps it and the value is shared.
    pub fn take_field(&mut self, key: &str) -> Self {
        match self {
            Self::Record(_, map, _) => match Arc::get_mut(map) {
                Some(fields) => std::mem::replace(
                    fields.get_mut(key).expect("checked field"),
                    Self::Lit(Literal::Unit),
                ),
                None => map[key].clone(),
            },
            Self::Variant(tag, fields, _) if tag == shiki_syntax::TUPLE => {
                let i = key.parse::<usize>().unwrap();
                match Arc::get_mut(fields) {
                    Some(items) => std::mem::replace(&mut items[i], Self::Lit(Literal::Unit)),
                    None => fields[i].clone(),
                }
            }
            other => other.field(key),
        }
    }

    /// `xs[i]` at the last use of `xs`; see [`Self::into_field`].
    pub fn into_item(self, i: i64, span: Span) -> Fallible<Value> {
        let Self::Array(xs, _) = self else {
            unreachable!("checked array")
        };
        let j = crate::array::offset(i, xs.len(), span)?;
        Ok(match xs {
            crate::array::Buffer::Values(mut values) => match Arc::get_mut(&mut values) {
                Some(items) => std::mem::replace(&mut items[j], Self::Lit(Literal::Unit)),
                None => values[j].clone(),
            },
            packed => packed.item(j),
        })
    }

    pub fn float(&self) -> Option<f64> {
        match self {
            Self::Lit(Literal::Float(x)) | Self::Tracked(x, _) => Some(*x),
            _ => None,
        }
    }

    pub fn integer(&self) -> i64 {
        let Self::Lit(Literal::Int(n)) = self else {
            unreachable!("checked Int")
        };
        *n
    }

    pub fn at(&self, i: i64, span: Span) -> Fallible<Value> {
        match self {
            Self::Array(xs, _) => Ok(xs.item(crate::array::offset(i, xs.len(), span)?)),
            Self::Soa(soa, _) => soa.at(i, span),
            Self::Slice(w, _) => Ok(w.item(crate::array::offset(i, w.len(), span)?)),
            Self::StrView(v) => {
                let j = crate::array::offset(i, v.len(), span)?;
                Ok(Self::Lit(Literal::Char(
                    v.char_at(j).expect("checked char index"),
                )))
            }
            _ => unreachable!("checked array"),
        }
    }

    pub fn variant(tag: &str, args: Vec<Value>, span: Span) -> Fallible<Self> {
        Self::tagged(tag.into(), args, span)
    }

    /// A struct literal's record from its values in slot order (ADR 0229).
    pub fn record_from(layout: &RecordLayout, values: Vec<Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(values.iter(), span)?;
        let fields = Fields::from_parts(layout.names.clone(), values);
        Ok(Self::Record(layout.name.clone(), Arc::new(fields), depth))
    }

    /// `Some(value)`, `Ok(value)` or another variant of one value with a
    /// static tag, in one allocation: the results of map lookups, string
    /// slices and decoders are built this way.
    pub fn wrap(tag: &'static str, value: Value, span: Span) -> Fallible<Self> {
        let depth = Self::depth(std::iter::once(&value), span)?;
        Ok(Self::Variant(
            Tag::from_static(tag),
            Arc::new([value]),
            depth,
        ))
    }

    /// `None`, without allocating.
    pub fn none() -> Self {
        Self::Variant(Tag::from_static("None"), no_fields(), 1)
    }

    /// A variant with a resolved tag and its values in one allocation,
    /// as the generated code builds variants and tuples (ADR 0229).
    pub fn tagged_array<const N: usize>(tag: Tag, args: [Value; N], span: Span) -> Fallible<Self> {
        let levels = 1 + usize::from(matches!(tag.0, TagText::Named(_)));
        if N == 0 {
            return Ok(Self::Variant(tag, no_fields(), levels));
        }
        let depth = Self::aggregate_depth(args.iter(), span, levels)?;
        Ok(Self::Variant(tag, Arc::new(args), depth))
    }

    /// A variant with a resolved tag (ADR 0229).
    pub fn tagged(tag: Tag, args: Vec<Value>, span: Span) -> Fallible<Self> {
        let levels = 1 + usize::from(matches!(tag.0, TagText::Named(_)));
        if args.is_empty() {
            return Ok(Self::Variant(tag, no_fields(), levels));
        }
        let depth = Self::aggregate_depth(args.iter(), span, levels)?;
        Ok(Self::Variant(tag, args.into(), depth))
    }

    pub fn record(name: &str, fields: BTreeMap<String, Value>, span: Span) -> Fallible<Self> {
        let depth = Self::depth(fields.values(), span)?;
        Ok(Self::Record(name.into(), Arc::new(fields.into()), depth))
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
            ("-", Self::Array(xs, _)) => return crate::operations::negate_all(&xs, span),
            ("-", Self::Lit(Int(n))) => Int(n.checked_neg().ok_or_else(|| overflow(span))?),
            ("-", Self::Data(d)) => return Ok(d.negate()),
            ("-", Self::Tracked(x, i)) => return Ok(crate::autodiff::unary(-x, i, -1.)),
            ("-", Self::Lit(Fixed(n))) => {
                Fixed(Box::new(n.checked_neg().ok_or_else(|| overflow(span))?))
            }
            ("-", Self::Lit(Narrow(dt, n))) => {
                Narrow(dt, f64::from_bits(n.to_bits() ^ (1u64 << 63)))
            }
            ("-", Self::Record(name, fields, depth)) if exact_kind(&name).is_some() => {
                let mut fields = (*fields).clone();
                // A number kept in binary flips its own sign (ADR 0245).
                let kept = match fields.get("canonical") {
                    Some(Self::Lit(String(t))) => t.source().and_then(|s| s.negate()),
                    _ => None,
                };
                let text = match kept {
                    Some(text) => text.map_err(|m| Diagnostic::new("SHK-R001", span, m))?,
                    None => {
                        let text = negate_exact(exact_text(&fields));
                        if text.len() > EXACT_LIMIT {
                            return Err(Diagnostic::new(
                                "SHK-R001",
                                span,
                                "exact number exceeds 1048576 bytes",
                            ));
                        }
                        text.into()
                    }
                };
                fields.insert("canonical".into(), Self::Lit(String(text)));
                return Ok(Self::Record(name, fields.into(), depth));
            }
            ("-", Self::Lit(Float(n))) => Float(f64::from_bits(n.to_bits() ^ (1u64 << 63))),
            ("!", Self::Lit(Bool(b))) => Bool(!b),
            ("~", Self::Lit(Int(n))) => Int(!n),
            ("~", Self::Lit(Fixed(n))) => Fixed(Box::new(!*n)),
            _ => unreachable!("checked unary operator"),
        }))
    }

    /// A comparison by reference, so a failed assertion can still show
    /// both operands. Equal to `binary(op, other).truth()`.
    pub fn compare(&self, op: &str, other: &Value, span: Span) -> Fallible<bool> {
        use Literal::*;
        use Value::Lit;
        let order = match (self, other) {
            _ if op == "==" || op == "!=" => return Ok((self == other) == (op == "==")),
            (Lit(Int(a)), Lit(Int(b))) => a.partial_cmp(b),
            (Lit(Bool(a)), Lit(Bool(b))) => a.partial_cmp(b),
            (Lit(Fixed(a)), Lit(Fixed(b))) => a.partial_cmp(b),
            (Lit(Narrow(_, a)), Lit(Narrow(_, b))) => a.partial_cmp(b),
            (Lit(Float(a)), Lit(Float(b))) => a.partial_cmp(b),
            (Lit(Char(a)), Lit(Char(b))) => a.partial_cmp(b),
            (Lit(String(a)), Lit(String(b))) => a.partial_cmp(b),
            (Self::StrView(a), Self::StrView(b)) => a.as_str().partial_cmp(b.as_str()),
            _ => return Ok(self.clone().binary(op, other.clone(), span)?.truth()),
        };
        Ok(order.is_some_and(|o| match op {
            "<" => o.is_lt(),
            "<=" => o.is_le(),
            ">" => o.is_gt(),
            _ => o.is_ge(),
        }))
    }

    pub fn binary(self, op: &str, other: Value, span: Span) -> Fallible<Value> {
        use Literal::*;
        use Value::Lit;
        if op == "==" || op == "!=" {
            return Ok(Lit(Bool((self == other) == (op == "=="))));
        }
        // Arrays, vectors and matrices combine element by element (ADR 0107).
        if matches!(self, Self::Array(..)) || matches!(other, Self::Array(..)) {
            return crate::operations::elementwise(self, op, other, span);
        }
        if op == "**"
            && let Self::Data(d) = &self
        {
            return d.method("powi", &[other], span);
        }
        if let (Self::Data(d), Self::Tracked(..)) = (&self, &other)
            && matches!(d.spec, shiki_syntax::Numeric::Complex(None))
            && matches!(op, "*" | "/")
        {
            return Ok(d.scale_tracked(op, &other));
        }
        if let (Self::Tracked(..), Self::Data(d)) = (&self, &other)
            && matches!(d.spec, shiki_syntax::Numeric::Complex(None))
            && op == "*"
        {
            return Ok(d.scale_tracked(op, &self));
        }
        if let (Self::Data(d), Self::Tracked(x, _)) | (Self::Tracked(x, _), Self::Data(d)) =
            (&self, &other)
        {
            crate::autodiff::unsupported();
            return Ok(d.scale(op, *x));
        }
        // `1.0 / r` divides a dimensionless 1.0 by the quantity (1/Ohm).
        if op == "/"
            && let (Lit(Float(x)), Self::Data(d)) = (&self, &other)
            && matches!(d.spec, shiki_syntax::Numeric::Quantity(_))
            && d.nodes.is_none()
        {
            let one = shiki_syntax::Dimension::named("One").expect("unit One");
            let scalar = crate::science::Data {
                spec: shiki_syntax::Numeric::Quantity(one),
                values: crate::science::storage(vec![*x]),
                nodes: None,
            };
            return scalar.binary(op, d, span);
        }
        if let (Self::Data(d), Lit(Float(x))) | (Lit(Float(x)), Self::Data(d)) = (&self, &other) {
            return Ok(d.scale(op, *x));
        }
        if matches!(op, "<" | "<=" | ">" | ">=") {
            let order = partial_order(&self, &other);
            return Ok(Lit(Bool(order.is_some_and(|o| match op {
                "<" => o.is_lt(),
                "<=" => o.is_le(),
                ">" => o.is_gt(),
                _ => o.is_ge(),
            }))));
        }
        if let (Self::Data(a), Self::Data(b)) = (&self, &other) {
            return a.binary(op, b, span);
        }
        // `'a'..='e'` and `0u8..<10u8` (#216).
        if matches!(op, "..<" | "..=") {
            let inclusive = op == "..=";
            match (&self, &other) {
                (Lit(Fixed(a)), Lit(Fixed(b))) => {
                    let source = Source::Fixed(**a, **b, inclusive);
                    return Ok(Value::Iterator(source.pipeline(), 1));
                }
                (Lit(Char(a)), Lit(Char(b))) => {
                    let end = u32::from(*b) + u32::from(inclusive);
                    let text: std::string::String =
                        (u32::from(*a)..end).filter_map(char::from_u32).collect();
                    return Ok(Value::Iterator(Source::Chars(text.into()).pipeline(), 1));
                }
                _ => {}
            }
        }
        Ok(Lit(match (self, other) {
            (Lit(Fixed(a)), Lit(Fixed(b))) => {
                if matches!(op, "/" | "%") && b.to_int() == Some(0) {
                    return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                }
                Fixed(Box::new(a.binary(op, *b).ok_or_else(|| overflow(span))?))
            }
            (Lit(Narrow(dt, a)), Lit(Narrow(_, b))) => {
                let result = match op {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    "/" => a / b,
                    "%" => a % b,
                    _ => unreachable!("checked float operator"),
                };
                let rounded = dt.round(result);
                let rounded = if rounded.is_nan() {
                    f64::from_bits(0x7ff8_0000_0000_0000)
                } else {
                    rounded
                };
                Narrow(dt, rounded)
            }
            (Lit(Int(a)), Lit(Int(b))) => {
                let result = match op {
                    "/" | "%" if b == 0 => {
                        return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
                    }
                    "..<" => return Ok(Value::Iterator(Source::Range(a..b).pipeline(), 1)),
                    "..=" => return Ok(Value::Iterator(Source::Inclusive(a..=b).pipeline(), 1)),
                    "+" => a.checked_add(b),
                    "-" => a.checked_sub(b),
                    "*" => a.checked_mul(b),
                    "**" if b < 0 => {
                        return Err(Diagnostic::new(
                            "SHK-R007",
                            span,
                            "negative integer exponent",
                        ));
                    }
                    "**" => shiki_syntax::checked_int_pow(a, b),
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
            (Lit(String(mut a)), Lit(String(b))) if op == "+" => {
                a.push_str(&b);
                String(a)
            }
            (a, b) if a.float().is_some() => return Ok(crate::autodiff::binary(op, &a, &b)),
            _ => unreachable!("checked binary operator"),
        }))
    }
}

/// The element of a tuple that `t.0 = v` writes (#216).
fn tuple_slot(name: &str) -> usize {
    name.parse().expect("checked tuple element")
}

/// The order of `<`, `<=`, `>` and `>=`. Tuples compare field by field from
/// the left and quantities of one unit by value (ADR 0115); a NaN anywhere
/// on the deciding path leaves the pair unordered, as in Rust.
fn partial_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Value::Variant(..), _) => crate::grow_stack(|| scalar_order(a, b)),
        _ => scalar_order(a, b),
    }
}

fn scalar_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    use Literal::*;
    use Value::Lit;
    match (a, b) {
        (Lit(Int(a)), Lit(Int(b))) => a.partial_cmp(b),
        (Lit(Bool(a)), Lit(Bool(b))) => a.partial_cmp(b),
        (Lit(Fixed(a)), Lit(Fixed(b))) => a.partial_cmp(b),
        (Lit(Narrow(_, a)), Lit(Narrow(_, b))) => a.partial_cmp(b),
        (a, b) if a.float().is_some() => a.float().unwrap().partial_cmp(&b.float().unwrap()),
        (Lit(Char(a)), Lit(Char(b))) => a.partial_cmp(b),
        (Lit(String(a)), Lit(String(b))) => a.partial_cmp(b),
        (Value::StrView(a), Value::StrView(b)) => a.as_str().partial_cmp(b.as_str()),
        (Value::Data(a), Value::Data(b)) => a.values[0].partial_cmp(&b.values[0]),
        (Value::Variant(tag, xs, _), Value::Variant(_, ys, _)) if tag == shiki_syntax::TUPLE => {
            for (x, y) in xs.iter().zip(ys.iter()) {
                match partial_order(x, y)? {
                    std::cmp::Ordering::Equal => {}
                    order => return Some(order),
                }
            }
            Some(xs.len().cmp(&ys.len()))
        }
        _ => unreachable!("checked comparison"),
    }
}

/// The comparisons whose failed assertion reports both operands.
pub fn is_comparison(op: &str) -> bool {
    matches!(op, "==" | "!=" | "<" | "<=" | ">" | ">=")
}

/// Characters of each operand shown by a failed assertion. Every backend
/// renders operands as println does and cuts them at this length.
pub const ASSERTION_PREVIEW: usize = 80;

/// Stops formatting once the preview is full, so a large operand is never
/// rendered in full.
struct Preview {
    text: String,
    chars: usize,
    cut: bool,
}

impl fmt::Write for Preview {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for c in s.chars() {
            if self.chars == ASSERTION_PREVIEW {
                self.cut = true;
                return Err(fmt::Error);
            }
            self.text.push(c);
            self.chars += 1;
        }
        Ok(())
    }
}

fn preview(value: &dyn fmt::Display) -> String {
    let mut out = Preview {
        text: String::new(),
        chars: 0,
        cut: false,
    };
    let _ = fmt::write(&mut out, format_args!("{value}"));
    if out.cut {
        out.text.push_str("...");
    }
    out.text
}

/// `called unwrap on Err("not found")`: the receiver, cut like an assertion
/// operand, so the cause of the failure is visible.
pub fn unwrap_failed(value: &dyn fmt::Display) -> String {
    format!("called unwrap on {}", preview(value))
}

/// `assertion failed: left == right; left: 1, right: 2`.
pub fn assertion_failed(op: &str, left: &dyn fmt::Display, right: &dyn fmt::Display) -> String {
    format!(
        "assertion failed: left {op} right; left: {}, right: {}",
        preview(left),
        preview(right)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cached_string_counts_do_not_grow_values() {
        // A `Text` adds two words to a `String`, within the largest variant.
        assert!(std::mem::size_of::<Literal>() <= 40);
        assert!(std::mem::size_of::<Value>() <= 48);
    }

    #[test]
    fn appending_in_place_clears_the_cached_counts() {
        let mut s = Value::Lit(Literal::String("ab".into()));
        let Value::Lit(Literal::String(t)) = &s else {
            unreachable!()
        };
        assert_eq!((t.char_len(), t.char_at(1)), (2, Some('b')));
        s.string_append_in_place(Value::Lit(Literal::String("式".into())));
        let Value::Lit(Literal::String(t)) = &s else {
            unreachable!()
        };
        assert_eq!((t.char_len(), t.char_at(2)), (3, Some('式')));
    }

    fn int(n: i64) -> Value {
        Value::Lit(Literal::Int(n))
    }

    #[test]
    fn shadowed_prelude_map_uses_record_equality_and_display() {
        let record = |fields: Vec<(&str, Value)>| {
            let fields = fields
                .into_iter()
                .map(|(k, v)| (k.into(), v))
                .collect::<Fields>();
            Value::Record("std::wasmgc_prelude::WgMap".into(), Arc::new(fields), 2)
        };
        let empty = Value::Variant("WgEmpty".into(), no_fields(), 1);
        let map = record(vec![("root", empty.clone())]);
        for (a, b) in [
            (record(vec![("n", int(1))]), record(vec![("n", int(2))])),
            (
                record(vec![("root", int(1))]),
                record(vec![("root", int(2))]),
            ),
            (record(vec![("root", Value::none())]), map.clone()),
            (
                record(vec![(
                    "root",
                    Value::Variant("WgNode".into(), no_fields(), 1),
                )]),
                map.clone(),
            ),
            (record(vec![("root", empty), ("n", int(1))]), map),
        ] {
            assert!(a == a.clone());
            assert!(a != b);
            assert!(b != a);
            assert!(a.to_string().starts_with("WgMap { "));
        }
    }

    fn map_ptr(v: &Value) -> *const ValueMap {
        let Value::Map(m, _) = v else { panic!("map") };
        Arc::as_ptr(m)
    }

    fn set_ptr(v: &Value) -> *const BTreeSet<Key> {
        let Value::Set(s) = v else { panic!("set") };
        Arc::as_ptr(s)
    }

    #[test]
    fn unique_map_updates_reuse_storage_and_shared_updates_detach_once() {
        let span = Span::default();
        let mut m = Value::Map(Default::default(), 1);
        let storage = map_ptr(&m);
        for i in 0..10_000 {
            m.map_insert_in_place(int(i % 97), int(i), span).unwrap();
            m.map_remove_in_place(int(i % 89), span).unwrap();
        }
        // No update copied the uniquely owned map.
        assert_eq!(map_ptr(&m), storage);

        let snapshot = m.clone();
        m.map_insert_in_place(int(1000), int(1), span).unwrap();
        let detached = map_ptr(&m);
        assert_ne!(detached, map_ptr(&snapshot));
        m.map_remove_in_place(int(1000), span).unwrap();
        m.map_insert_in_place(int(1001), int(2), span).unwrap();
        // After one copy the variable owns its map again.
        assert_eq!(map_ptr(&m), detached);
        let Value::Map(before, _) = &snapshot else {
            panic!("map")
        };
        assert!(!before.contains_key(&Key::Int(1001)));

        // Removing an absent key leaves a shared map shared.
        let mut shared = snapshot.clone();
        shared.map_remove_in_place(int(-1), span).unwrap();
        assert_eq!(map_ptr(&shared), map_ptr(&snapshot));
    }

    #[test]
    fn nested_map_updates_keep_a_conservative_depth_bound() {
        let span = Span::default();
        let deep = Value::array(vec![Value::array(vec![int(0)], span).unwrap()], span).unwrap();
        let mut m = Value::Map(Default::default(), 1);
        m.map_insert_in_place(int(0), deep, span).unwrap();
        m.map_insert_in_place(int(1), int(1), span).unwrap();
        assert_eq!(m.shallow_depth(), 3);
        // Removing the deepest value never rescans the rest: the depth stays
        // an upper bound, which only guards the recursion limit.
        m.map_remove_in_place(int(0), span).unwrap();
        assert_eq!(m.shallow_depth(), 3);
        assert!(
            m == {
                let mut expected = Value::Map(Default::default(), 1);
                expected.map_insert_in_place(int(1), int(1), span).unwrap();
                expected
            }
        );
    }

    #[test]
    fn unique_set_updates_reuse_storage_and_no_ops_stay_shared() {
        let mut s = Value::Set(Default::default());
        let storage = set_ptr(&s);
        for i in 0..10_000 {
            s.set_mutate_in_place("insert", int(i % 97));
            s.set_mutate_in_place("remove", int(i % 89));
        }
        assert_eq!(set_ptr(&s), storage);

        let snapshot = s.clone();
        s.set_mutate_in_place("insert", int(96));
        s.set_mutate_in_place("remove", int(-1));
        assert_eq!(set_ptr(&s), set_ptr(&snapshot));
        s.set_mutate_in_place("remove", int(96));
        assert_ne!(set_ptr(&s), set_ptr(&snapshot));
        let Value::Set(before) = &snapshot else {
            panic!("set")
        };
        assert!(before.contains(&Key::Int(96)));
    }
}
