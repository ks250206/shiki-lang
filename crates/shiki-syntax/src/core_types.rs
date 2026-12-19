// Generated Rust programs also embed this file, without compiler dependencies.
#[cfg_attr(feature = "span-serde", derive(serde::Serialize, serde::Deserialize))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub file: usize,
    pub start: usize,
    pub end: usize,
}

impl Span {
    /// The first offset of compiler-generated code (ADR 0108): far beyond
    /// the end of any source file, yet a valid 32-bit `usize`, since
    /// generated Rust embeds spans and also builds for wasm32.
    pub const SYNTHETIC: usize = 1 << 31;

    /// Whether the span belongs to generated code and has no source text.
    pub fn is_synthetic(&self) -> bool {
        self.start >= Self::SYNTHETIC
    }
}

/// A single call frame captured when a runtime trap unwinds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackFrame {
    pub function: String,
    pub span: Span,
}

/// Boxed backtrace stored on a runtime trap diagnostic so `Fallible<T>` stays
/// compact on deeply recursive parser and evaluator stacks.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Backtrace {
    pub frames: Vec<StackFrame>,
    pub omitted: usize,
}

/// Maximum number of stack frames stored on a runtime trap diagnostic.
pub const MAX_BACKTRACE_FRAMES: usize = 32;

#[derive(Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub span: Span,
    pub message: String,
    pub backtrace: Option<Box<Backtrace>>,
}
impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            span,
            message: message.into(),
            backtrace: None,
        }
    }

    pub fn push_frame(&mut self, function: impl Into<String>, span: Span) {
        let bt = self.backtrace.get_or_insert_with(Default::default);
        if bt.frames.len() < MAX_BACKTRACE_FRAMES {
            bt.frames.push(StackFrame {
                function: function.into(),
                span,
            });
        } else {
            bt.omitted += 1;
        }
    }
}
pub type Fallible<T> = Result<T, Diagnostic>;

/// Compute Int powers identically at compile time and on runtime targets.
/// Only 0 and ±1 can produce an i64 result beyond the u32 exponent limit.
pub fn checked_int_pow(base: i64, exponent: i64) -> Option<i64> {
    match (base, exponent) {
        (_, ..0) => None,
        (_, 0) | (1, _) => Some(1),
        (0, _) => Some(0),
        (-1, n) => Some(if n & 1 == 0 { 1 } else { -1 }),
        (x, n) => x.checked_pow(u32::try_from(n).ok()?),
    }
}

// I64 uses the existing Int representation. Keep the other widths distinct
// even when their values fit in an Int. Checked operations use the target
// width, including for signed MIN % -1 and the full U128 range.
macro_rules! fixed_widths {
    ($($tag:ident : $repr:ident),+ $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Width { $($tag),+ }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Fixed { $($tag($repr)),+ }

        impl Width {
            pub const ALL: &[Self] = &[$(Self::$tag),+];

            pub fn named(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($tag) => Some(Self::$tag),)+
                    _ => None,
                }
            }
            pub fn conversion(name: &str) -> Option<Self> {
                match name {
                    $(concat!("to_", stringify!($repr)) => Some(Self::$tag),)+
                    _ => None,
                }
            }
            pub fn suffix(self) -> &'static str {
                match self { $(Self::$tag => stringify!($repr)),+ }
            }
            /// The type name, such as `U16`.
            pub fn name(self) -> &'static str {
                match self { $(Self::$tag => stringify!($tag)),+ }
            }
            pub fn parse(self, digits: &str, radix: u32) -> Option<Fixed> {
                match self {
                    $(Self::$tag => <$repr>::from_str_radix(digits, radix).ok().map(Fixed::$tag)),+
                }
            }
            pub fn from_int(self, n: i64) -> Option<Fixed> {
                match self { $(Self::$tag => n.try_into().ok().map(Fixed::$tag)),+ }
            }
            pub fn from_i128(self, n: i128) -> Option<Fixed> {
                match self { $(Self::$tag => n.try_into().ok().map(Fixed::$tag)),+ }
            }
            pub fn limit(self, name: &str) -> Option<Fixed> {
                match (self, name) {
                    $((Self::$tag, "MIN") => Some(Fixed::$tag(<$repr>::MIN)),
                      (Self::$tag, "MAX") => Some(Fixed::$tag(<$repr>::MAX)),)+
                    _ => None,
                }
            }
        }
        impl Fixed {
            pub fn width(self) -> Width {
                match self { $(Self::$tag(_) => Width::$tag),+ }
            }
            pub fn to_int(self) -> Option<i64> {
                match self { $(Self::$tag(x) => x.try_into().ok()),+ }
            }
            /// The same value at width `w`, if it fits.
            pub fn convert(self, w: Width) -> Option<Fixed> {
                let wide: Option<i128> = match self { $(Self::$tag(x) => x.try_into().ok()),+ };
                match (wide, self, w) {
                    (Some(n), _, _) => w.from_i128(n),
                    // Only a U128 above i128::MAX is left; only U128 holds it.
                    (None, Self::U128(x), Width::U128) => Some(Self::U128(x)),
                    _ => None,
                }
            }
            pub fn to_f64(self) -> f64 {
                match self { $(Self::$tag(x) => x as f64),+ }
            }
            pub fn checked_neg(self) -> Option<Self> {
                match self { $(Self::$tag(x) => x.checked_neg().map(Self::$tag)),+ }
            }
            /// `wrapping_neg`, `abs`, `signum` and `checked_abs` at this
            /// width (ADR 0115). `None` reports an overflow.
            pub fn unary(self, op: &str) -> Option<Self> {
                match self {
                    $(Self::$tag(x) => match op {
                        "wrapping_neg" => Some(x.wrapping_neg()),
                        "abs" | "checked_abs" => Magnitude::checked_magnitude(x),
                        "signum" => Some(Magnitude::sign(x)),
                        _ => None,
                    }.map(Self::$tag),)+
                }
            }
            pub fn checked_pow(self, n: u32) -> Option<Self> {
                match self { $(Self::$tag(x) => x.checked_pow(n).map(Self::$tag)),+ }
            }
            /// Digits in `radix` (2..=36), lowercase, with a leading `-`
            /// for a negative value.
            pub fn to_string_radix(self, radix: u32) -> String {
                match self { $(Self::$tag(x) => {
                    let (negative, magnitude) = Magnitude::split(x);
                    radix_digits(negative, magnitude, radix)
                }),+ }
            }
            /// See [`bit_method`]. `None` reports a bit index outside the width.
            pub fn bit_method(self, op: &str, n: i64, flag: bool) -> Option<BitOutcome<Self>> {
                match self {
                    $(Self::$tag(x) => bit_method(x, op, n, flag).map(|r| match r {
                        BitOutcome::Int(n) => BitOutcome::Int(n),
                        BitOutcome::Bool(b) => BitOutcome::Bool(b),
                        BitOutcome::Value(v) => BitOutcome::Value(Self::$tag(v)),
                    }),)+
                }
            }
            pub fn binary(self, op: &str, rhs: Self) -> Option<Self> {
                match (self, rhs) {
                    $((Self::$tag(x), Self::$tag(y)) => match op {
                        "+" | "checked_add" => x.checked_add(y),
                        "-" | "checked_sub" => x.checked_sub(y),
                        "*" | "checked_mul" => x.checked_mul(y),
                        "/" | "checked_div" => x.checked_div(y),
                        "%" | "checked_rem" => x.checked_rem(y),
                        "wrapping_add" => Some(x.wrapping_add(y)),
                        "wrapping_sub" => Some(x.wrapping_sub(y)),
                        "wrapping_mul" => Some(x.wrapping_mul(y)),
                        "saturating_add" => Some(x.saturating_add(y)),
                        "saturating_sub" => Some(x.saturating_sub(y)),
                        "saturating_mul" => Some(x.saturating_mul(y)),
                        "rem_euclid" => x.checked_rem_euclid(y),
                        "div_euclid" => x.checked_div_euclid(y),
                        "&" => Some(x & y),
                        "|" => Some(x | y),
                        "^" => Some(x ^ y),
                        "<<" => x.checked_shl(y.try_into().ok()?),
                        ">>" => x.checked_shr(y.try_into().ok()?),
                        _ => None,
                    }.map(Self::$tag),)+
                    _ => None,
                }
            }
        }
        /// Two's-complement bitwise complement at this width (`~x`).
        impl std::ops::Not for Fixed {
            type Output = Self;
            fn not(self) -> Self {
                match self { $(Self::$tag(x) => Self::$tag(!x)),+ }
            }
        }
        impl std::fmt::Display for Fixed {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self { $(Self::$tag(x) => x.fmt(f)),+ }
            }
        }
    };
}

/// Sign-aware helpers for every integer width (ADR 0115).
pub trait Magnitude: Sized {
    fn checked_magnitude(self) -> Option<Self>;
    fn sign(self) -> Self;
    fn split(self) -> (bool, u128);
}

macro_rules! magnitude {
    (signed: $($s:ty),+; unsigned: $($u:ty),+) => {
        $(impl Magnitude for $s {
            fn checked_magnitude(self) -> Option<Self> { self.checked_abs() }
            fn sign(self) -> Self { self.signum() }
            fn split(self) -> (bool, u128) { (self < 0, i128::from(self).unsigned_abs()) }
        })+
        $(impl Magnitude for $u {
            fn checked_magnitude(self) -> Option<Self> { Some(self) }
            fn sign(self) -> Self { self.min(1) }
            fn split(self) -> (bool, u128) { (false, u128::from(self)) }
        })+
    };
}
magnitude!(signed: i8, i16, i32, i64, i128; unsigned: u8, u16, u32, u64, u128);

/// The digits of a magnitude in `radix` (2..=36), lowercase.
pub fn radix_digits(negative: bool, mut magnitude: u128, radix: u32) -> String {
    let mut digits = vec![];
    loop {
        let d = (magnitude % u128::from(radix)) as u32;
        digits.push(char::from_digit(d, radix).unwrap());
        magnitude /= u128::from(radix);
        if magnitude == 0 {
            break;
        }
    }
    if negative {
        digits.push('-');
    }
    digits.iter().rev().collect()
}

fixed_widths!(I8: i8, I16: i16, I32: i32, I128: i128,
              U8: u8, U16: u16, U32: u32, U64: u64, U128: u128);

/// Integer methods that inspect or rearrange the two's-complement bits of a
/// value at its own width (`Int` has 64 bits). Every runtime calls these.
pub const BIT_METHODS: &[&str] = &[
    "bit",
    "count_ones",
    "count_zeros",
    "leading_zeros",
    "rotate_left",
    "rotate_right",
    "swap_bytes",
    "trailing_zeros",
    "with_bit",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitOutcome<T> {
    Int(i64),
    Bool(bool),
    Value(T),
}

pub trait BitOps: Copy {
    const BITS: u32;
    fn count_ones(self) -> u32;
    fn leading_zeros(self) -> u32;
    fn trailing_zeros(self) -> u32;
    fn rotate_left(self, n: u32) -> Self;
    fn rotate_right(self, n: u32) -> Self;
    fn swap_bytes(self) -> Self;
    fn with_bit(self, i: u32, on: bool) -> Self;
    fn bit(self, i: u32) -> bool;
}

macro_rules! bit_ops {
    ($($t:ty),+) => {$(
        impl BitOps for $t {
            const BITS: u32 = <$t>::BITS;
            fn count_ones(self) -> u32 { <$t>::count_ones(self) }
            fn leading_zeros(self) -> u32 { <$t>::leading_zeros(self) }
            fn trailing_zeros(self) -> u32 { <$t>::trailing_zeros(self) }
            fn rotate_left(self, n: u32) -> Self { <$t>::rotate_left(self, n) }
            fn rotate_right(self, n: u32) -> Self { <$t>::rotate_right(self, n) }
            fn swap_bytes(self) -> Self { <$t>::swap_bytes(self) }
            fn with_bit(self, i: u32, on: bool) -> Self {
                let mask: $t = 1 << i;
                if on { self | mask } else { self & !mask }
            }
            fn bit(self, i: u32) -> bool { (self >> i) & 1 == 1 }
        }
    )+};
}
bit_ops!(i8, i16, i32, i64, i128, u8, u16, u32, u64, u128);

/// One of [`BIT_METHODS`]. `n` is the Int argument of `rotate_left`,
/// `rotate_right`, `bit` and `with_bit`, and `flag` the Bool argument of
/// `with_bit`. A rotation is modular: the count is reduced with the Euclidean
/// remainder by the width, so a negative count rotates the other way and any
/// count is valid. A bit index outside `0..width` is `None` (SHK-R001).
pub fn bit_method<T: BitOps>(x: T, op: &str, n: i64, flag: bool) -> Option<BitOutcome<T>> {
    let width = i64::from(T::BITS);
    let count = |c: u32| BitOutcome::Int(i64::from(c));
    Some(match op {
        "count_ones" => count(x.count_ones()),
        "count_zeros" => count(T::BITS - x.count_ones()),
        "leading_zeros" => count(x.leading_zeros()),
        "trailing_zeros" => count(x.trailing_zeros()),
        "rotate_left" | "rotate_right" => {
            // The remainder lies in 0..width and therefore fits u32.
            let k = n.rem_euclid(width) as u32;
            BitOutcome::Value(if op == "rotate_left" {
                x.rotate_left(k)
            } else {
                x.rotate_right(k)
            })
        }
        "swap_bytes" => BitOutcome::Value(x.swap_bytes()),
        "bit" | "with_bit" => {
            if !(0..width).contains(&n) {
                return None;
            }
            let i = n as u32;
            if op == "bit" {
                BitOutcome::Bool(x.bit(i))
            } else {
                BitOutcome::Value(x.with_bit(i, flag))
            }
        }
        _ => unreachable!("checked bit method"),
    })
}

/// The endian-annotated integer types of packet layouts (ADR 0108). Each is
/// the same value type as its base (`I64Be` is `Int`); the byte order only
/// decides how a `@packet` or `@bitfield` record writes it. Returns the base
/// type name and whether the order is big-endian.
pub fn endian_type(name: &str) -> Option<(&'static str, bool)> {
    Some(match name {
        "U16Be" => ("U16", true),
        "U16Le" => ("U16", false),
        "U32Be" => ("U32", true),
        "U32Le" => ("U32", false),
        "U64Be" => ("U64", true),
        "U64Le" => ("U64", false),
        "I16Be" => ("I16", true),
        "I16Le" => ("I16", false),
        "I32Be" => ("I32", true),
        "I32Le" => ("I32", false),
        "I64Be" => ("I64", true),
        "I64Le" => ("I64", false),
        _ => return None,
    })
}

/// The endian-annotated type names, for completion and documentation.
pub const ENDIAN_TYPES: &[&str] = &[
    "U16Be", "U16Le", "U32Be", "U32Le", "U64Be", "U64Le", "I16Be", "I16Le", "I32Be", "I32Le",
    "I64Be", "I64Le",
];

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Unit,
    Int(i64),
    Fixed(Box<Fixed>),
    Narrow(Dtype, f64),
    Float(f64),
    Bool(bool),
    String(Text),
    Char(char),
}

/// The text of a `String` value. Clones share the text, which is copied
/// only when a shared text is changed, so passing, storing or reading a
/// string never copies it (ADR 0227). It caches its length in Unicode
/// scalar values, so `len()` is O(1) after the first call and `get(i)` is
/// O(1) for ASCII text, and the last char position it located, so a scan
/// with `get(i)` over a non-ASCII string costs amortized O(1) per step. The
/// caches belong to the shared text, so every clone reuses what one of them
/// counted. They never change the value: equality, ordering and hashing
/// compare the text only. Any mutable access clears them.
///
/// A text can also stand for a value that renders it on the first read
/// ([`Text::lazy`], ADR 0245): `std.exact` keeps a `BigInt` in binary and
/// writes its decimal digits only when something reads them.
/// Maximum UTF-8 byte length stored inline in [`Text`] without heap allocation.
/// 22 bytes + 1 byte length + 1 byte enum tag = 24 bytes total.
const INLINE_CAP: usize = 22;

pub struct Text {
    repr: TextRepr,
}

enum TextRepr {
    Inline { len: u8, buf: [u8; INLINE_CAP] },
    Shared(std::sync::Arc<TextStorage>),
}

struct TextStorage {
    text: String,
    /// Scalar count + 1, or 0 when not yet counted.
    chars: std::sync::atomic::AtomicUsize,
    /// The last located position as `char index << 32 | byte offset`;
    /// both fit in 32 bits, else the text is too long to use it.
    cursor: std::sync::atomic::AtomicU64,
    /// The value that renders the text, which `text` is empty for. Boxed,
    /// so an ordinary text pays one pointer for it.
    lazy: Option<Box<Lazy>>,
}

struct Lazy {
    value: Box<dyn TextSource>,
    text: std::sync::OnceLock<String>,
}

/// A value that a [`Text`] stands for and renders on its first read
/// (ADR 0245). Its text must never change.
pub trait TextSource: std::any::Any + Send + Sync {
    /// The text the value stands for.
    fn render(&self) -> String;
    fn as_any(&self) -> &dyn std::any::Any;
    /// Whether `other` renders the same text, when that is known without
    /// rendering either.
    fn same_text(&self, other: &dyn TextSource) -> Option<bool> {
        let _ = other;
        None
    }
    /// The text of the value with its sign flipped (unary `-` on a
    /// `std.exact` number), or the reason it has none. `None` when the
    /// value cannot say, so the caller works on the text.
    fn negate(&self) -> Option<Result<Text, &'static str>> {
        None
    }
}

impl TextStorage {
    fn new(text: String, lazy: Option<Box<Lazy>>) -> Self {
        Self {
            text,
            chars: std::sync::atomic::AtomicUsize::new(0),
            cursor: std::sync::atomic::AtomicU64::new(0),
            lazy,
        }
    }

    fn text(&self) -> &String {
        match &self.lazy {
            None => &self.text,
            Some(lazy) => lazy.text.get_or_init(|| lazy.value.render()),
        }
    }
}

impl Clone for TextStorage {
    /// A copy to change, so it holds the rendered text and no source.
    fn clone(&self) -> Self {
        use std::sync::atomic::Ordering::Relaxed;
        Self {
            text: self.text().clone(),
            chars: std::sync::atomic::AtomicUsize::new(self.chars.load(Relaxed)),
            cursor: std::sync::atomic::AtomicU64::new(self.cursor.load(Relaxed)),
            lazy: None,
        }
    }
}

impl Text {
    pub const fn new() -> Self {
        Self {
            repr: TextRepr::Inline {
                len: 0,
                buf: [0; INLINE_CAP],
            },
        }
    }

    #[inline]
    pub fn as_str(&self) -> &str {
        match &self.repr {
            TextRepr::Inline { len, buf } => {
                let bytes = &buf[..usize::from(*len)];
                debug_assert!(std::str::from_utf8(bytes).is_ok());
                // SAFETY: Every constructor and mutator only copies valid UTF-8
                // slices into `buf` and sets `len` to the exact UTF-8 byte length.
                unsafe { std::str::from_utf8_unchecked(bytes) }
            }
            TextRepr::Shared(storage) => storage.text().as_str(),
        }
    }

    #[inline]
    pub fn as_bytes(&self) -> &[u8] {
        match &self.repr {
            TextRepr::Inline { len, buf } => &buf[..usize::from(*len)],
            TextRepr::Shared(storage) => storage.text().as_bytes(),
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match &self.repr {
            TextRepr::Inline { len, .. } => usize::from(*len),
            TextRepr::Shared(storage) => storage.text().len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn into_string(self) -> String {
        match self.repr {
            TextRepr::Inline { len, buf } => {
                let bytes = &buf[..usize::from(len)];
                debug_assert!(std::str::from_utf8(bytes).is_ok());
                // SAFETY: `buf[..len]` is always valid UTF-8.
                unsafe { std::str::from_utf8_unchecked(bytes) }.to_owned()
            }
            TextRepr::Shared(shared) => match std::sync::Arc::try_unwrap(shared) {
                Ok(TextStorage {
                    lazy: Some(lazy), ..
                }) => lazy
                    .text
                    .into_inner()
                    .unwrap_or_else(|| lazy.value.render()),
                Ok(storage) => storage.text,
                Err(shared) => shared.text().clone(),
            },
        }
    }

    /// Append `rhs` in place, promoting inline storage to heap storage only
    /// when the combined length exceeds [`INLINE_CAP`], and copying shared
    /// storage only when another value shares it.
    pub fn push_str(&mut self, rhs: &str) {
        if rhs.is_empty() {
            return;
        }
        match &mut self.repr {
            TextRepr::Inline { len, buf } => {
                let n = usize::from(*len);
                if n + rhs.len() <= INLINE_CAP {
                    buf[n..n + rhs.len()].copy_from_slice(rhs.as_bytes());
                    *len = (n + rhs.len()) as u8;
                    return;
                }
                let mut s = String::with_capacity(n + rhs.len());
                debug_assert!(std::str::from_utf8(&buf[..n]).is_ok());
                // SAFETY: `buf[..n]` is always valid UTF-8.
                s.push_str(unsafe { std::str::from_utf8_unchecked(&buf[..n]) });
                s.push_str(rhs);
                self.repr = TextRepr::Shared(std::sync::Arc::new(TextStorage::new(s, None)));
            }
            TextRepr::Shared(shared) => {
                let storage = Self::make_mut_storage(shared);
                storage.text.push_str(rhs);
            }
        }
    }

    pub fn push(&mut self, ch: char) {
        let mut tmp = [0u8; 4];
        self.push_str(ch.encode_utf8(&mut tmp));
    }

    pub fn clear(&mut self) {
        match &mut self.repr {
            TextRepr::Inline { len, .. } => *len = 0,
            TextRepr::Shared(shared) => {
                let storage = Self::make_mut_storage(shared);
                storage.text.clear();
            }
        }
    }

    fn make_mut_storage(shared: &mut std::sync::Arc<TextStorage>) -> &mut TextStorage {
        let storage = std::sync::Arc::make_mut(shared);
        if let Some(lazy) = storage.lazy.take() {
            storage.text = lazy
                .text
                .into_inner()
                .unwrap_or_else(|| lazy.value.render());
        }
        *storage.chars.get_mut() = 0;
        *storage.cursor.get_mut() = 0;
        storage
    }

    /// The text that `value` renders, rendered on the first read: until
    /// then only [`Text::source`] reads it (ADR 0245).
    pub fn lazy(value: impl TextSource) -> Self {
        Self {
            repr: TextRepr::Shared(std::sync::Arc::new(TextStorage::new(
                String::new(),
                Some(Box::new(Lazy {
                    value: Box::new(value),
                    text: std::sync::OnceLock::new(),
                })),
            ))),
        }
    }

    /// The value this text stands for, if it was made by [`Text::lazy`]
    /// and has not been changed since.
    pub fn source(&self) -> Option<&dyn TextSource> {
        let TextRepr::Shared(shared) = &self.repr else {
            return None;
        };
        Some(&*shared.lazy.as_ref()?.value)
    }

    /// The value this text stands for, if it is a `T`.
    pub fn source_as<T: TextSource>(&self) -> Option<&T> {
        self.source()?.as_any().downcast_ref()
    }

    /// Whether the text has been written out, as every text not made by
    /// [`Text::lazy`] is.
    pub fn is_rendered(&self) -> bool {
        match &self.repr {
            TextRepr::Inline { .. } => true,
            TextRepr::Shared(shared) => match shared.lazy.as_ref() {
                Some(lazy) => lazy.text.get().is_some(),
                None => true,
            },
        }
    }

    /// Whether `self` and `other` share their heap storage, so that neither was
    /// copied from the other.
    pub fn shares(&self, other: &Self) -> bool {
        match (&self.repr, &other.repr) {
            (TextRepr::Shared(a), TextRepr::Shared(b)) => std::sync::Arc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The number of Unicode scalar values, counted once.
    pub fn char_len(&self) -> usize {
        use std::sync::atomic::Ordering::Relaxed;
        match &self.repr {
            TextRepr::Inline { len, buf } => {
                let bytes = &buf[..usize::from(*len)];
                if bytes.is_ascii() {
                    bytes.len()
                } else {
                    bytes.iter().filter(|&&b| (b & 0xC0) != 0x80).count()
                }
            }
            TextRepr::Shared(storage) => match storage.chars.load(Relaxed) {
                0 => {
                    let bytes = storage.text().as_bytes();
                    let n = if bytes.is_ascii() {
                        bytes.len()
                    } else {
                        bytes.iter().filter(|&&b| (b & 0xC0) != 0x80).count()
                    };
                    storage.chars.store(n + 1, Relaxed);
                    n
                }
                n => n - 1,
            },
        }
    }

    /// Whether every character is ASCII, so char and byte offsets agree.
    pub fn is_ascii_text(&self) -> bool {
        self.char_len() == self.len()
    }

    /// The char at scalar index `i`.
    pub fn char_at(&self, i: usize) -> Option<char> {
        let byte = self.byte_offset(i)?;
        self[byte..].chars().next()
    }

    /// The byte offset of the char at scalar index `i`, or the length of
    /// the text for `i` equal to the number of chars.
    pub fn byte_offset(&self, i: usize) -> Option<usize> {
        use std::sync::atomic::Ordering::Relaxed;
        match &self.repr {
            TextRepr::Inline { len, buf } => {
                let bytes = &buf[..usize::from(*len)];
                if bytes.is_ascii() {
                    return (i <= bytes.len()).then_some(i);
                }
                let mut at = 0usize;
                let mut byte = 0usize;
                while byte < bytes.len() {
                    if at == i {
                        return Some(byte);
                    }
                    byte += utf8_width(bytes[byte]);
                    at += 1;
                }
                (at == i).then_some(bytes.len())
            }
            TextRepr::Shared(storage) => {
                let n = self.char_len();
                if i > n {
                    return None;
                }
                let text = storage.text();
                let bytes = text.as_bytes();
                if n == bytes.len() || i == 0 {
                    return Some(i);
                }
                if i == n {
                    return Some(bytes.len());
                }
                // Walk from the nearest of the start, the cached position and the
                // end, then remember where the char was found.
                let packed = storage.cursor.load(Relaxed);
                let (mut at, mut byte) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
                if at >= n || !text.is_char_boundary(byte) {
                    (at, byte) = (0, 0);
                }
                if i < at && at - i > i {
                    (at, byte) = (0, 0);
                }
                if i > at && i - at > n - i {
                    (at, byte) = (n, bytes.len());
                }
                while at < i {
                    byte += utf8_width(bytes[byte]);
                    at += 1;
                }
                while at > i {
                    byte -= 1;
                    while (bytes[byte] & 0xC0) == 0x80 {
                        byte -= 1;
                    }
                    at -= 1;
                }
                if let (Ok(a), Ok(b)) = (u32::try_from(at), u32::try_from(byte)) {
                    storage
                        .cursor
                        .store((u64::from(a) << 32) | u64::from(b), Relaxed);
                }
                Some(byte)
            }
        }
    }

    /// The chars from scalar index `start` up to `end`, if both are within
    /// the text and `start <= end`. ASCII text is sliced in O(1).
    pub fn char_slice(&self, start: usize, end: usize) -> Option<&str> {
        if start > end {
            return None;
        }
        if let TextRepr::Shared(storage) = &self.repr {
            let text = storage.text();
            let cached = storage.chars.load(std::sync::atomic::Ordering::Relaxed);
            if cached == text.len() + 1 {
                return text.get(start..end);
            }
        }
        let a = self.byte_offset(start)?;
        let b = self.byte_offset(end)?;
        Some(&self[a..b])
    }
}

fn utf8_width(lead: u8) -> usize {
    match lead {
        0..0x80 => 1,
        0xC0..0xE0 => 2,
        0xE0..0xF0 => 3,
        _ => 4,
    }
}

impl Default for Text {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for Text {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            repr: match &self.repr {
                TextRepr::Inline { len, buf } => TextRepr::Inline {
                    len: *len,
                    buf: *buf,
                },
                TextRepr::Shared(shared) => TextRepr::Shared(shared.clone()),
            },
        }
    }
}

impl From<String> for Text {
    #[inline]
    fn from(text: String) -> Self {
        if text.len() <= INLINE_CAP {
            return Self::from(text.as_str());
        }
        Self {
            repr: TextRepr::Shared(std::sync::Arc::new(TextStorage::new(text, None))),
        }
    }
}

impl From<&str> for Text {
    #[inline]
    fn from(text: &str) -> Self {
        if text.len() <= INLINE_CAP {
            let mut buf = [0u8; INLINE_CAP];
            buf[..text.len()].copy_from_slice(text.as_bytes());
            return Self {
                repr: TextRepr::Inline {
                    len: text.len() as u8,
                    buf,
                },
            };
        }
        Self {
            repr: TextRepr::Shared(std::sync::Arc::new(TextStorage::new(text.to_owned(), None))),
        }
    }
}

impl From<&String> for Text {
    #[inline]
    fn from(text: &String) -> Self {
        Self::from(text.as_str())
    }
}

impl From<char> for Text {
    #[inline]
    fn from(c: char) -> Self {
        let mut buf = [0u8; INLINE_CAP];
        let len = c.encode_utf8(&mut buf).len() as u8;
        Self {
            repr: TextRepr::Inline { len, buf },
        }
    }
}

impl From<Text> for String {
    fn from(text: Text) -> Self {
        text.into_string()
    }
}

impl std::ops::Deref for Text {
    type Target = str;
    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for Text {
    fn as_ref(&self) -> &str {
        self
    }
}

impl std::borrow::Borrow<str> for Text {
    fn borrow(&self) -> &str {
        self
    }
}

impl PartialEq for Text {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        match (&self.repr, &other.repr) {
            (TextRepr::Inline { len: a, buf: ab }, TextRepr::Inline { len: b, buf: bb }) => {
                a == b && ab[..usize::from(*a)] == bb[..usize::from(*b)]
            }
            (TextRepr::Shared(a), TextRepr::Shared(b)) => {
                if std::sync::Arc::ptr_eq(a, b) {
                    return true;
                }
                if let (Some(la), Some(lb)) = (a.lazy.as_ref(), b.lazy.as_ref())
                    && let Some(same) = la.value.same_text(&*lb.value)
                {
                    return same;
                }
                a.text().as_bytes() == b.text().as_bytes()
            }
            _ => self.as_bytes() == other.as_bytes(),
        }
    }
}

impl Eq for Text {}

impl PartialEq<str> for Text {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for Text {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for Text {
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<Text> for str {
    fn eq(&self, other: &Text) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<Text> for &str {
    fn eq(&self, other: &Text) -> bool {
        *self == other.as_str()
    }
}

impl PartialEq<Text> for String {
    fn eq(&self, other: &Text) -> bool {
        self == other.as_str()
    }
}

impl FromIterator<char> for Text {
    fn from_iter<I: IntoIterator<Item = char>>(iter: I) -> Self {
        Self::from(String::from_iter(iter))
    }
}

impl<'a> FromIterator<&'a str> for Text {
    fn from_iter<I: IntoIterator<Item = &'a str>>(iter: I) -> Self {
        Self::from(String::from_iter(iter))
    }
}

impl FromIterator<String> for Text {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        Self::from(String::from_iter(iter))
    }
}

impl PartialOrd for Text {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Text {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_bytes().cmp(other.as_bytes())
    }
}

impl std::hash::Hash for Text {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write(self.as_bytes());
        state.write_u8(0xff);
    }
}

impl std::fmt::Debug for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl std::fmt::Display for Text {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self.as_str(), f)
    }
}

/// Canonical SI dimensions. A temperature reading is an affine point, while
/// a difference (and the K in a product such as J/K) is a linear quantity.
#[derive(Debug, Clone, Copy)]
pub struct Dimension {
    /// Exponents in kg, m, s, A, K, mol, cd order.
    pub exponents: [i16; 7],
    pub absolute: bool,
    /// `Celsius` or `Fahrenheit` when a temperature was written in a unit
    /// whose zero is not absolute zero. Its value is still kept in Kelvin
    /// and the type equals the Kelvin type, but a product, quotient or
    /// power of it is rejected and messages name it (#190).
    pub origin: Option<&'static str>,
}

impl PartialEq for Dimension {
    fn eq(&self, other: &Self) -> bool {
        self.exponents == other.exponents && self.absolute == other.absolute
    }
}
impl Eq for Dimension {}

const UNITS: &[(&str, [i16; 7])] = &[
    ("One", [0, 0, 0, 0, 0, 0, 0]),
    ("Kilogram", [1, 0, 0, 0, 0, 0, 0]),
    ("Meter", [0, 1, 0, 0, 0, 0, 0]),
    ("Second", [0, 0, 1, 0, 0, 0, 0]),
    ("Ampere", [0, 0, 0, 1, 0, 0, 0]),
    ("Kelvin", [0, 0, 0, 0, 1, 0, 0]),
    ("Mole", [0, 0, 0, 0, 0, 1, 0]),
    ("Candela", [0, 0, 0, 0, 0, 0, 1]),
    ("Hertz", [0, 0, -1, 0, 0, 0, 0]),
    ("Newton", [1, 1, -2, 0, 0, 0, 0]),
    ("Joule", [1, 2, -2, 0, 0, 0, 0]),
    ("Watt", [1, 2, -3, 0, 0, 0, 0]),
    ("Volt", [1, 2, -3, -1, 0, 0, 0]),
    ("Ohm", [1, 2, -3, -2, 0, 0, 0]),
    ("Hz", [0, 0, -1, 0, 0, 0, 0]),
    ("Farad", [-1, -2, 4, 2, 0, 0, 0]),
    ("Siemens", [-1, -2, 3, 2, 0, 0, 0]),
    ("SiemensPerMeter", [-1, -3, 3, 2, 0, 0, 0]),
    ("Henry", [1, 2, -2, -2, 0, 0, 0]),
    ("Coulomb", [0, 0, 1, 1, 0, 0, 0]),
    ("Pascal", [1, -1, -2, 0, 0, 0, 0]),
    ("SquareMeter", [0, 2, 0, 0, 0, 0, 0]),
    ("CubicMeter", [0, 3, 0, 0, 0, 0, 0]),
    ("MeterPerSecond", [0, 1, -1, 0, 0, 0, 0]),
];
impl Dimension {
    pub fn named(s: &str) -> Option<Self> {
        let name = if s == "DeltaKelvin" { "Kelvin" } else { s };
        UNITS.iter().find(|(n, _)| *n == name).map(|(_, e)| Self {
            exponents: *e,
            absolute: s == "Kelvin",
            origin: None,
        })
    }
    pub fn pow(self, n: i16) -> Option<Self> {
        let mut result = self;
        for e in &mut result.exponents {
            *e = e.checked_mul(n)?;
        }
        result.absolute &= n == 1;
        if n != 1 {
            result.origin = None;
        }
        Some(result)
    }
    pub fn sqrt(self) -> Option<Self> {
        self.exponents.iter().all(|e| e % 2 == 0).then(|| Self {
            exponents: self.exponents.map(|e| e / 2),
            absolute: false,
            origin: None,
        })
    }
    pub fn combine(self, op: &str, other: Self) -> Option<Self> {
        if matches!(op, "+" | "-") {
            if self.exponents != other.exponents {
                return None;
            }
            let absolute = match (self.absolute, op, other.absolute) {
                (true, "+", true) | (false, "-", true) => return None,
                (true, "-", true) => false,
                _ => self.absolute || other.absolute,
            };
            // A temperature moved by a difference keeps its written unit.
            let origin = if !absolute {
                None
            } else if self.absolute {
                self.origin
            } else {
                other.origin
            };
            return Some(Self {
                absolute,
                origin,
                ..self
            });
        }
        let mut v = self.exponents;
        for (a, b) in v.iter_mut().zip(other.exponents) {
            *a = match op {
                "*" => a.checked_add(b)?,
                "/" => a.checked_sub(b)?,
                _ => return None,
            };
        }
        Some(Self {
            exponents: v,
            absolute: false,
            origin: None,
        })
    }
}
impl Dimension {
    /// The unit as the program wrote it, for messages: `Celsius` for a
    /// temperature written in Celsius, otherwise the canonical name (#190).
    pub fn written(&self) -> String {
        self.origin.map_or_else(|| self.to_string(), str::to_owned)
    }
}
impl std::fmt::Display for Dimension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some((name, _)) = UNITS.iter().find(|(_, d)| d == &self.exponents) {
            return f.write_str(if *name == "Kelvin" && !self.absolute {
                "DeltaKelvin"
            } else {
                name
            });
        }
        let mut sep = "";
        for (name, e) in ["kg", "m", "s", "A", "K", "mol", "cd"]
            .iter()
            .zip(self.exponents)
        {
            if e != 0 {
                write!(f, "{sep}{name}^{e}")?;
                sep = " ";
            }
        }
        Ok(())
    }
}

impl Dimension {
    /// Canonical SI symbol that always round-trips through [`parse_unit_str`]
    /// with scale 1.0 and offset 0.0.
    pub fn canonical_symbol(self) -> String {
        if let Some((name, _)) = UNITS.iter().find(|(_, d)| d == &self.exponents) {
            let sym = match *name {
                "One" => "1",
                "Kilogram" => "kg",
                "Meter" => "m",
                "Second" => "s",
                "Ampere" => "A",
                "Kelvin" => {
                    if self.absolute {
                        "K"
                    } else {
                        "ΔK"
                    }
                }
                "Mole" => "mol",
                "Candela" => "cd",
                "Hertz" | "Hz" => "Hz",
                "Newton" => "N",
                "Joule" => "J",
                "Watt" => "W",
                "Volt" => "V",
                "Ohm" => "Ω",
                "Farad" => "F",
                "Siemens" => "S",
                "SiemensPerMeter" => "S/m",
                "Henry" => "H",
                "Coulomb" => "C",
                "Pascal" => "Pa",
                "SquareMeter" => "m²",
                "CubicMeter" => "m³",
                "MeterPerSecond" => "m/s",
                _ => unreachable!(),
            };
            return sym.to_owned();
        }
        let bases = ["kg", "m", "s", "A", "K", "mol", "cd"];
        let mut num = Vec::new();
        let mut den = Vec::new();
        for (sym, e) in bases.iter().zip(self.exponents) {
            if e > 0 {
                if e == 1 {
                    num.push((*sym).to_owned());
                } else {
                    num.push(format!("{sym}^{e}"));
                }
            } else if e < 0 {
                let p = -(e as i32);
                if p == 1 {
                    den.push((*sym).to_owned());
                } else {
                    den.push(format!("{sym}^{p}"));
                }
            }
        }
        match (num.is_empty(), den.is_empty()) {
            (true, true) => "1".into(),
            (false, true) => num.join("*"),
            (true, false) => {
                if den.len() == 1 {
                    format!("1/{}", den[0])
                } else {
                    format!("1/({})", den.join("*"))
                }
            }
            (false, false) => {
                let n = num.join("*");
                if den.len() == 1 {
                    format!("{n}/{}", den[0])
                } else {
                    format!("{n}/({})", den.join("*"))
                }
            }
        }
    }
}

/// A parsed physical unit with its SI dimension and affine map `si = value * scale + offset`.
#[derive(Debug, Clone, PartialEq)]
pub struct ParsedUnit {
    pub dim: Dimension,
    pub scale: f64,
    pub offset: f64,
    pub symbol: String,
}

fn si_symbol_prefix(s: &str) -> Option<(f64, &str)> {
    if let Some(rest) = s.strip_prefix("da") {
        return Some((1e1, rest));
    }
    let ch = s.chars().next()?;
    let rest = &s[ch.len_utf8()..];
    if rest.is_empty() {
        return None;
    }
    let factor = match ch {
        'q' => 1e-30,
        'r' => 1e-27,
        'y' => 1e-24,
        'z' => 1e-21,
        'a' => 1e-18,
        'f' => 1e-15,
        'p' => 1e-12,
        'n' => 1e-9,
        'u' | 'µ' | 'μ' => 1e-6,
        'm' => 1e-3,
        'c' => 1e-2,
        'd' => 1e-1,
        'h' => 1e2,
        'k' => 1e3,
        'M' => 1e6,
        'G' => 1e9,
        'T' => 1e12,
        'P' => 1e15,
        'E' => 1e18,
        'Z' => 1e21,
        'Y' => 1e24,
        'R' => 1e27,
        'Q' => 1e30,
        _ => return None,
    };
    Some((factor, rest))
}

fn lookup_exact_unit(atom: &str) -> Option<ParsedUnit> {
    let make = |base: &str, scale: f64, offset: f64, sym: &str| -> Option<ParsedUnit> {
        Some(ParsedUnit {
            dim: Dimension::named(base)?,
            scale,
            offset,
            symbol: sym.to_owned(),
        })
    };
    match atom {
        "1" | "One" => make("One", 1.0, 0.0, "1"),
        "kg" | "Kilogram" => make("Kilogram", 1.0, 0.0, "kg"),
        "g" | "Gram" => make("Kilogram", 1e-3, 0.0, "g"),
        "m" | "Meter" => make("Meter", 1.0, 0.0, "m"),
        "s" | "Second" => make("Second", 1.0, 0.0, "s"),
        "min" | "Minute" => make("Second", 60.0, 0.0, "min"),
        "h" | "Hour" => make("Second", 3600.0, 0.0, "h"),
        "d" | "Day" => make("Second", 86400.0, 0.0, "d"),
        "A" | "Ampere" => make("Ampere", 1.0, 0.0, "A"),
        "K" | "Kelvin" => make("Kelvin", 1.0, 0.0, "K"),
        "°C" | "degC" | "Celsius" => make("Kelvin", 1.0, 273.15, "°C"),
        "°F" | "degF" | "Fahrenheit" => {
            make("Kelvin", 5.0 / 9.0, 273.15 - 32.0 * (5.0 / 9.0), "°F")
        }
        "ΔK" | "dK" | "DeltaKelvin" => make("DeltaKelvin", 1.0, 0.0, "ΔK"),
        "Δ°C" | "DeltaCelsius" => make("DeltaKelvin", 1.0, 0.0, "Δ°C"),
        "Δ°F" | "DeltaFahrenheit" => make("DeltaKelvin", 5.0 / 9.0, 0.0, "Δ°F"),
        "mol" | "Mole" => make("Mole", 1.0, 0.0, "mol"),
        "cd" | "Candela" => make("Candela", 1.0, 0.0, "cd"),
        "Hz" | "Hertz" => make("Hertz", 1.0, 0.0, "Hz"),
        "N" | "Newton" => make("Newton", 1.0, 0.0, "N"),
        "J" | "Joule" => make("Joule", 1.0, 0.0, "J"),
        "W" | "Watt" => make("Watt", 1.0, 0.0, "W"),
        "V" | "Volt" => make("Volt", 1.0, 0.0, "V"),
        "Ω" | "Ohm" | "ohm" => make("Ohm", 1.0, 0.0, "Ω"),
        "F" | "Farad" => make("Farad", 1.0, 0.0, "F"),
        "S" | "Siemens" => make("Siemens", 1.0, 0.0, "S"),
        "SiemensPerMeter" => make("SiemensPerMeter", 1.0, 0.0, "S/m"),
        "H" | "Henry" => make("Henry", 1.0, 0.0, "H"),
        "C" | "Coulomb" => make("Coulomb", 1.0, 0.0, "C"),
        "Pa" | "Pascal" => make("Pascal", 1.0, 0.0, "Pa"),
        "SquareMeter" => make("SquareMeter", 1.0, 0.0, "m²"),
        "CubicMeter" => make("CubicMeter", 1.0, 0.0, "m³"),
        "MeterPerSecond" => make("MeterPerSecond", 1.0, 0.0, "m/s"),
        "L" | "l" | "Liter" | "Litre" => make("CubicMeter", 1e-3, 0.0, "L"),
        "eV" | "ElectronVolt" => make("Joule", 1.602_176_634e-19, 0.0, "eV"),
        "Å" | "Angstrom" => make("Meter", 1e-10, 0.0, "Å"),
        "atm" | "Atmosphere" => make("Pascal", 101325.0, 0.0, "atm"),
        "bar" | "Bar" => make("Pascal", 1e5, 0.0, "bar"),
        "Wh" => make("Joule", 3600.0, 0.0, "Wh"),
        "Ah" => make("Coulomb", 3600.0, 0.0, "Ah"),
        _ => None,
    }
}

fn lookup_prefixed_base(base: &str) -> Option<(Dimension, f64)> {
    let (dim_name, scale) = match base {
        "g" => ("Kilogram", 1e-3),
        "m" => ("Meter", 1.0),
        "s" => ("Second", 1.0),
        "A" => ("Ampere", 1.0),
        "K" => ("Kelvin", 1.0),
        "mol" => ("Mole", 1.0),
        "cd" => ("Candela", 1.0),
        "Hz" => ("Hertz", 1.0),
        "N" => ("Newton", 1.0),
        "J" => ("Joule", 1.0),
        "W" => ("Watt", 1.0),
        "V" => ("Volt", 1.0),
        "Ω" | "Ohm" | "ohm" => ("Ohm", 1.0),
        "F" => ("Farad", 1.0),
        "S" => ("Siemens", 1.0),
        "H" => ("Henry", 1.0),
        "C" => ("Coulomb", 1.0),
        "Pa" => ("Pascal", 1.0),
        "L" | "l" => ("CubicMeter", 1e-3),
        "eV" => ("Joule", 1.602_176_634e-19),
        "bar" => ("Pascal", 1e5),
        "Wh" => ("Joule", 3600.0),
        "Ah" => ("Coulomb", 3600.0),
        _ => return None,
    };
    Some((Dimension::named(dim_name)?, scale))
}

struct UnitStrParser<'a> {
    rest: &'a str,
    depth: usize,
}

impl<'a> UnitStrParser<'a> {
    fn skip_ws(&mut self) {
        self.rest = self.rest.trim_start();
    }

    fn eat(&mut self, ch: char) -> bool {
        if let Some(r) = self.rest.strip_prefix(ch) {
            self.rest = r;
            true
        } else {
            false
        }
    }

    fn check_linear(u: &ParsedUnit) -> Result<(), String> {
        if u.offset != 0.0 {
            return Err("use Kelvin or a temperature difference in a compound unit".into());
        }
        Ok(())
    }

    fn check_scale(scale: f64) -> Result<(), String> {
        if !scale.is_finite() || scale <= 0.0 {
            return Err("unit scale outside F64 range".into());
        }
        Ok(())
    }

    fn parse_superscript_exp(&mut self) -> Option<i16> {
        let mut s = self.rest;
        let neg = if let Some(r) = s.strip_prefix('⁻') {
            s = r;
            true
        } else {
            false
        };
        let mut digits = String::new();
        while let Some(c) = s.chars().next() {
            let d = match c {
                '⁰' => '0',
                '¹' => '1',
                '²' => '2',
                '³' => '3',
                '⁴' => '4',
                '⁵' => '5',
                '⁶' => '6',
                '⁷' => '7',
                '⁸' => '8',
                '⁹' => '9',
                _ => break,
            };
            digits.push(d);
            s = &s[c.len_utf8()..];
        }
        if digits.is_empty() {
            return None;
        }
        let n = digits.parse::<i32>().ok()?;
        let signed = if neg { n.checked_neg()? } else { n };
        let exp = i16::try_from(signed).ok()?;
        self.rest = s;
        Some(exp)
    }

    fn parse_atom(&mut self) -> Result<ParsedUnit, String> {
        self.skip_ws();
        let bytes = self.rest;
        let mut end = 0;
        for (i, c) in bytes.char_indices() {
            if c.is_whitespace()
                || matches!(
                    c,
                    '*' | '·'
                        | '/'
                        | '^'
                        | '('
                        | ')'
                        | '['
                        | ']'
                        | '⁻'
                        | '⁰'
                        | '¹'
                        | '²'
                        | '³'
                        | '⁴'
                        | '⁵'
                        | '⁶'
                        | '⁷'
                        | '⁸'
                        | '⁹'
                )
            {
                break;
            }
            end = i + c.len_utf8();
        }
        if end == 0 {
            return Err("expected unit name or symbol".into());
        }
        let token = &self.rest[..end];
        self.rest = &self.rest[end..];
        // Shiki prefix syntax: e.g. Kilo[Meter], Milli[Second]
        if self.eat('[') {
            let (factor, _) = si_prefix(&token.to_ascii_lowercase())
                .ok_or_else(|| format!("unknown SI prefix '{token}'"))?;
            self.depth += 1;
            if self.depth > 16 {
                return Err("unit expression nests too deeply".into());
            }
            let mut inner = self.parse_expr()?;
            self.depth -= 1;
            self.skip_ws();
            if !self.eat(']') {
                return Err("expected ']' in unit expression".into());
            }
            Self::check_linear(&inner)?;
            inner.scale *= factor;
            Self::check_scale(inner.scale)?;
            inner.symbol = format!("{token}[{}]", inner.symbol);
            return Ok(inner);
        }
        if let Some(u) = lookup_exact_unit(token) {
            return Ok(u);
        }
        if let Some((factor, base)) = si_symbol_prefix(token)
            && let Some((dim, base_scale)) = lookup_prefixed_base(base)
        {
            let scale = factor * base_scale;
            Self::check_scale(scale)?;
            return Ok(ParsedUnit {
                dim,
                scale,
                offset: 0.0,
                symbol: token.to_owned(),
            });
        }
        Err(format!("unknown SI unit '{token}'"))
    }

    fn parse_factor(&mut self) -> Result<ParsedUnit, String> {
        self.skip_ws();
        let mut u = if self.eat('(') {
            self.depth += 1;
            if self.depth > 16 {
                return Err("unit expression nests too deeply".into());
            }
            let inner = self.parse_expr()?;
            self.depth -= 1;
            self.skip_ws();
            if !self.eat(')') {
                return Err("expected ')' in unit expression".into());
            }
            inner
        } else {
            self.parse_atom()?
        };
        let exp = if self.eat('^') {
            let sign = if self.eat('-') { -1 } else { 1 };
            let start = self.rest;
            let mut len = 0;
            while len < start.len() && start.as_bytes()[len].is_ascii_digit() {
                len += 1;
            }
            if len == 0 {
                return Err("expected integer exponent in unit".into());
            }
            let n = start[..len]
                .parse::<i32>()
                .ok()
                .and_then(|v| v.checked_mul(sign))
                .and_then(|v| i16::try_from(v).ok())
                .ok_or_else(|| "expected a signed 16-bit exponent".to_string())?;
            self.rest = &start[len..];
            Some(n)
        } else {
            self.parse_superscript_exp()
        };
        if let Some(n) = exp {
            Self::check_linear(&u)?;
            u.dim = u
                .dim
                .pow(n)
                .ok_or_else(|| "dimension exponent overflow".to_string())?;
            u.scale = u.scale.powi(i32::from(n));
            Self::check_scale(u.scale)?;
        }
        Ok(u)
    }

    fn parse_expr(&mut self) -> Result<ParsedUnit, String> {
        let mut lhs = self.parse_factor()?;
        loop {
            self.skip_ws();
            let op = if self.eat('*') || self.eat('·') {
                "*"
            } else if self.eat('/') {
                "/"
            } else {
                break;
            };
            let rhs = self.parse_factor()?;
            Self::check_linear(&lhs)?;
            Self::check_linear(&rhs)?;
            lhs.dim = lhs
                .dim
                .combine(op, rhs.dim)
                .ok_or_else(|| "dimension exponent overflow".to_string())?;
            if op == "*" {
                lhs.scale *= rhs.scale;
            } else {
                lhs.scale /= rhs.scale;
            }
            Self::check_scale(lhs.scale)?;
        }
        Ok(lhs)
    }
}

/// Parse an SI unit string (such as `"km"`, `"ms"`, `"m/s^2"`, `"°C"`, `"Kilo[Meter]"`).
pub fn parse_unit_str(input: &str) -> Result<ParsedUnit, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("unit string must be nonempty".into());
    }
    let mut parser = UnitStrParser {
        rest: trimmed,
        depth: 0,
    };
    let mut unit = parser.parse_expr()?;
    parser.skip_ws();
    if !parser.rest.is_empty() {
        return Err(format!("unexpected trailing unit text {:?}", parser.rest));
    }
    unit.symbol = trimmed.to_owned();
    Ok(unit)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dtype {
    F16,
    BF16,
    F32,
    F64,
}
impl Dtype {
    pub const ALL: [Self; 4] = [Self::F16, Self::BF16, Self::F32, Self::F64];

    pub fn named(name: &str) -> Option<Self> {
        match name {
            "F16" => Some(Self::F16),
            "BF16" => Some(Self::BF16),
            "F32" => Some(Self::F32),
            "F64" => Some(Self::F64),
            _ => None,
        }
    }

    pub fn conversion(name: &str) -> Option<Self> {
        match name {
            "to_f16" => Some(Self::F16),
            "to_bf16" => Some(Self::BF16),
            "to_f32" => Some(Self::F32),
            _ => None,
        }
    }

    /// The shortest decimal that rounds back to `x` at this width, as a
    /// binary64 whose own shortest form (F64 display) is that decimal:
    /// `0.1f32` shows as `0.1`, not `0.10000000149011612`.
    pub fn shortest(self, x: f64) -> f64 {
        if self == Self::F64 || !x.is_finite() || x == 0.0 {
            return x;
        }
        if self == Self::F32 {
            return format!("{}", x as f32).parse().unwrap_or(x);
        }
        // `{:.ne}` has n + 1 significant digits.
        for n in 0..17 {
            let y: f64 = format!("{x:.n$e}").parse().unwrap_or(x);
            if self.round(y) == x {
                return y;
            }
        }
        x
    }

    // Round binary64 directly to the target grid, without a binary32
    // intermediate that could turn a near-tie into an exact midpoint.
    pub fn round(self, x: f64) -> f64 {
        let (fraction, max_exp) = match self {
            Self::F16 => (10, 15),
            Self::BF16 => (7, 127),
            Self::F32 => return (x as f32).into(),
            Self::F64 => return x,
        };
        if !x.is_finite() {
            return x;
        }
        let exp = ((x.to_bits() >> 52) & 0x7ff) as i32 - 1023;
        if exp > max_exp {
            return f64::INFINITY.copysign(x);
        }
        // Below the smallest normal, the subnormal spacing is constant.
        let power = |e: i32| f64::from_bits(((1023 + e) as u64) << 52);
        let unit = power(exp.max(1 - max_exp) - fraction);
        let y = (x / unit).round_ties_even() * unit;
        if y.abs() >= power(max_exp + 1) {
            f64::INFINITY.copysign(x)
        } else {
            y
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Numeric {
    Quantity(Dimension),
    Complex(Option<Dimension>),
    Tensor(Dtype, Vec<usize>),
}
/// Prefixes for unit expressions and explicit from_* / in_* conversions.
pub(crate) fn si_prefix(name: &str) -> Option<(f64, &'static str)> {
    Some(match name {
        "quecto" => (1e-30, "q"),
        "ronto" => (1e-27, "r"),
        "yocto" => (1e-24, "y"),
        "zepto" => (1e-21, "z"),
        "atto" => (1e-18, "a"),
        "femto" => (1e-15, "f"),
        "pico" => (1e-12, "p"),
        "nano" => (1e-9, "n"),
        "micro" => (1e-6, "µ"),
        "milli" => (1e-3, "m"),
        "centi" => (1e-2, "c"),
        "deci" => (1e-1, "d"),
        "deca" => (1e1, "da"),
        "hecto" => (1e2, "h"),
        "kilo" => (1e3, "k"),
        "mega" => (1e6, "M"),
        "giga" => (1e9, "G"),
        "tera" => (1e12, "T"),
        "peta" => (1e15, "P"),
        "exa" => (1e18, "E"),
        "zetta" => (1e21, "Z"),
        "yotta" => (1e24, "Y"),
        "ronna" => (1e27, "R"),
        "quetta" => (1e30, "Q"),
        _ => return None,
    })
}

pub fn si_factor(name: &str) -> Option<f64> {
    si_prefix(name).map(|(factor, _)| factor)
}

impl Numeric {
    // None inside Complex denotes bare F64, distinct from Quantity[F64,One].
    pub fn product(&self, op: &str, other: &Self) -> Option<Self> {
        let dim = |s: &Self| match s {
            Self::Quantity(d) | Self::Complex(Some(d)) => *d,
            _ => Dimension {
                exponents: [0; 7],
                absolute: false,
                origin: None,
            },
        };
        if matches!(self, Self::Tensor(..)) || matches!(other, Self::Tensor(..)) {
            return None;
        }
        let d = dim(self).combine(op, dim(other))?;
        Some(match (self, other) {
            (Self::Quantity(_), Self::Quantity(_)) => Self::Quantity(d),
            (Self::Complex(None), Self::Complex(None)) => Self::Complex(None),
            _ => Self::Complex(Some(d)),
        })
    }
    pub fn tensor(dtype: Dtype, shape: Vec<usize>, span: Span) -> Fallible<Self> {
        // Bound allocations consistently on wasm32 and 64-bit hosts.
        if shape.is_empty()
            || shape.len() > 8
            || shape.contains(&0)
            || shape
                .iter()
                .try_fold(1usize, |n, d| n.checked_mul(*d))
                .is_none_or(|n| n > 1_048_576)
        {
            return Err(Diagnostic::new(
                "SHK-T009",
                span,
                "expected 1–8 positive dimensions and at most 1048576 elements",
            ));
        }
        Ok(Self::Tensor(dtype, shape))
    }
}
impl std::fmt::Display for Numeric {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Complex(None) => f.write_str("Complex[F64]"),
            Self::Complex(Some(d)) => write!(f, "Complex[Quantity[F64, {d}]]"),
            Self::Quantity(unit) => write!(f, "Quantity[F64, {unit}]"),
            Self::Tensor(dtype, shape) => {
                write!(f, "Tensor[{dtype:?}")?;
                for d in shape {
                    write!(f, ", {d}")?;
                }
                f.write_str("]")
            }
        }
    }
}

// Internal constructor shared by tuple expressions, patterns and types.
pub const TUPLE: &str = "@tuple";
/// The callee of `[A, B]` after an expression (ADR 0169): a list of type
/// arguments of a generic function, type or method. It is never a call;
/// the checker reads it as written types, or rejects it.
pub const TYPE_LIST: &str = "@type_arguments";

// The linked name of `std.order.Reverse`, both its type and its variant.
// Ordered keys compare a Reverse value in the opposite direction (ADR 0091).
pub const REVERSE: &str = "std::order::Reverse";

/// Returns whether a linked type or variant name refers to `std.order.Reverse`
/// (including when imported from a dependency package, `#<pkg>::std::order::Reverse`).
pub fn is_reverse(name: &str) -> bool {
    name == REVERSE
        || name
            .strip_prefix('#')
            .and_then(|rest| rest.split_once("::"))
            .is_some_and(|(pkg, tail)| {
                !pkg.is_empty() && pkg.bytes().all(|b| b.is_ascii_digit()) && tail == REVERSE
            })
}

/// IEEE 754 rounding directions, shared by the evaluator and the portable
/// runtime. The spelling is also the corresponding SMT-LIB constant.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rounding {
    Rne,
    Rna,
    Rtp,
    Rtn,
    Rtz,
}

impl Rounding {
    pub const MODES: [(&'static str, Self); 5] = [
        ("RNE", Self::Rne),
        ("RNA", Self::Rna),
        ("RTP", Self::Rtp),
        ("RTN", Self::Rtn),
        ("RTZ", Self::Rtz),
    ];

    pub fn parse(mode: &str, span: Span) -> Fallible<Self> {
        Self::MODES
            .into_iter()
            .find(|(name, _)| *name == mode)
            .map(|(_, value)| value)
            .ok_or_else(|| {
                Diagnostic::new("SHK-R004", span, "expected an IEEE 754 rounding direction")
            })
    }

    pub fn to_int(self, value: f64, span: Span) -> Fallible<i64> {
        let rounded = match self {
            Self::Rne => value.round_ties_even(),
            Self::Rna => value.round(),
            Self::Rtp => value.ceil(),
            Self::Rtn => value.floor(),
            Self::Rtz => value.trunc(),
        };
        // i64::MAX rounds up to 2^63 in binary64. That endpoint is excluded.
        if (i64::MIN as f64..-(i64::MIN as f64)).contains(&rounded) {
            Ok(rounded as i64)
        } else {
            Err(Diagnostic::new(
                "SHK-R001",
                span,
                "rounded value outside the Int range",
            ))
        }
    }

    pub fn to_f64(self, value: i64) -> f64 {
        let nearest = value as f64;
        // Compare as i128: a cast to i64 would saturate at the upper end.
        let n = i128::from(value);
        let r = nearest as i128;
        if r == n || self == Self::Rne {
            return nearest;
        }
        let other = if r < n {
            nearest.next_up()
        } else {
            nearest.next_down()
        };
        let a = other as i128;
        let adjust = match self {
            Self::Rne => false,
            Self::Rna => a.abs() > r.abs() && (n - r).abs() == (n - a).abs(),
            Self::Rtp => r < n,
            Self::Rtn => r > n,
            Self::Rtz => r.abs() > n.abs(),
        };
        if adjust { other } else { nearest }
    }
}

/// `F64.MAX`, `F32.EPSILON` and the other named limits of a float type
/// (ADR 0115). An `F32` limit is the nearest F32 value.
pub fn float_limit(name: &str) -> Option<Literal> {
    let (ty, limit) = name.split_once('.')?;
    let (f64_value, f32_value) = match limit {
        "MAX" => (f64::MAX, f32::MAX),
        "MIN" => (f64::MIN, f32::MIN),
        "MIN_POSITIVE" => (f64::MIN_POSITIVE, f32::MIN_POSITIVE),
        "EPSILON" => (f64::EPSILON, f32::EPSILON),
        "INFINITY" => (f64::INFINITY, f32::INFINITY),
        "NEG_INFINITY" => (f64::NEG_INFINITY, f32::NEG_INFINITY),
        "NAN" => (f64::NAN, f32::NAN),
        _ => return None,
    };
    match ty {
        "F64" => Some(Literal::Float(f64_value)),
        "F32" => Some(Literal::Narrow(Dtype::F32, f64::from(f32_value))),
        _ => None,
    }
}

/// The name a variant tag shows as: without its module prefix and, for a
/// variant that several enums of its module declare (keyed `Enum@Tag`,
/// #183), without its enum. The tuple tag `@tuple` is left alone.
pub fn variant_name(tag: &str) -> &str {
    let local = tag.rsplit("::").next().unwrap_or(tag);
    match local.find('@') {
        Some(i) if i > 0 => &local[i + 1..],
        _ => local,
    }
}
