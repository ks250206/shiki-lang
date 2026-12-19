//! Primitive operations of `F64`, `Char` and strings in Core (ADR 0288).
//!
//! An intrinsic is one closed operation with a fixed name, a fixed number
//! of operands and either a fixed signature or one of the few generic
//! forms over any closed value type (`value.eq`, `value.cmp`,
//! `value.text`) or any type (`value.nests`). It never calls back into the program. Everything built
//! from these, such as `Map`, `Set`, iterators and most string methods, is
//! ordinary Core lowered from the WasmGC prelude (`std.wasmgc_prelude`).
use super::IrTy;

macro_rules! intrinsics {
    ($($variant:ident = $name:literal ($($p:ident),*) -> $r:ident $(, $b:ident)?;)*) => {
        /// The intrinsic operations, in their canonical (dump) order.
        #[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Intrinsic {
            $($variant,)*
        }

        impl Intrinsic {
            /// Every intrinsic in declaration order.
            pub const ALL: &'static [Intrinsic] = &[$(Intrinsic::$variant,)*];

            /// The canonical spelling of the dump (`f64.add`).
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                }
            }

            /// Operand kinds and result kind.
            fn kinds(self) -> (&'static [Kind], Kind) {
                match self {
                    $(Self::$variant => (&[$(Kind::$p),*], Kind::$r),)*
                }
            }

            /// Whether the operation allocates (`resource`).
            pub fn allocates(self) -> bool {
                match self {
                    $(Self::$variant => false $(|| stringify!($b) == "alloc")?,)*
                }
            }

            /// Whether the operation records state for a later instruction
            /// (`Effectful`: ordered and never deleted, even when unused).
            pub fn records(self) -> bool {
                match self {
                    $(Self::$variant => false $(|| stringify!($b) == "record")?,)*
                }
            }
        }
    };
}

/// The type of one operand or result: a fixed type or the type `T`
/// shared by every `Any` position of one instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Unit,
    Int,
    Bool,
    F64,
    Char,
    String,
    Bytes,
    Any,
}

intrinsics! {
    // Arithmetic of IEEE 754 binary64, as the evaluator computes it.
    F64Bits = "f64.bits"(F64) -> Int;
    F64FromBits = "f64.from_bits"(Int) -> F64;
    IntUnsignedText = "int.unsigned_text"(Int) -> String, alloc;
    F64ToF32 = "f64.to_f32"(F64) -> F64;
    F64ToF16 = "f64.to_f16"(F64) -> F64;
    F64ToBF16 = "f64.to_bf16"(F64) -> F64;
    F64IsInfinite = "f64.is_infinite"(F64) -> Bool;
    F64Add = "f64.add"(F64, F64) -> F64;
    F64Sub = "f64.sub"(F64, F64) -> F64;
    F64Mul = "f64.mul"(F64, F64) -> F64;
    F64Div = "f64.div"(F64, F64) -> F64;
    F64Rem = "f64.rem"(F64, F64) -> F64;
    F64Neg = "f64.neg"(F64) -> F64;
    F64Abs = "f64.abs"(F64) -> F64;
    F64Sqrt = "f64.sqrt"(F64) -> F64;
    F64Floor = "f64.floor"(F64) -> F64;
    F64Ceil = "f64.ceil"(F64) -> F64;
    F64Round = "f64.round"(F64) -> F64;
    F64Trunc = "f64.trunc"(F64) -> F64;
    F64Min = "f64.min"(F64, F64) -> F64;
    F64Max = "f64.max"(F64, F64) -> F64;
    F64Pow = "f64.pow"(F64, F64) -> F64;
    F64Powi = "f64.powi"(F64, Int) -> F64;
    F64Atan2 = "f64.atan2"(F64, F64) -> F64;
    F64Hypot = "f64.hypot"(F64, F64) -> F64;
    F64Sin = "f64.sin"(F64) -> F64;
    F64Cos = "f64.cos"(F64) -> F64;
    F64Tan = "f64.tan"(F64) -> F64;
    F64Asin = "f64.asin"(F64) -> F64;
    F64Acos = "f64.acos"(F64) -> F64;
    F64Atan = "f64.atan"(F64) -> F64;
    F64Exp = "f64.exp"(F64) -> F64;
    F64Ln = "f64.ln"(F64) -> F64;
    F64Log10 = "f64.log10"(F64) -> F64;
    F64Log2 = "f64.log2"(F64) -> F64;
    F64Sinh = "f64.sinh"(F64) -> F64;
    F64Cosh = "f64.cosh"(F64) -> F64;
    F64Tanh = "f64.tanh"(F64) -> F64;
    F64Cbrt = "f64.cbrt"(F64) -> F64;
    F64IsNan = "f64.is_nan"(F64) -> Bool;
    F64IsFinite = "f64.is_finite"(F64) -> Bool;
    // `Int` to the nearest `F64`, and an `F64` truncated toward zero and
    // saturated to `Int` (NaN gives 0); callers check the range first.
    IntToF64 = "int.to_f64"(Int) -> F64;
    F64ToInt = "f64.to_int"(F64) -> Int;
    // Bitwise `Int` operations; `int.shl` and `int.shr` require callers to
    // guard shift counts to 0..64 first.
    IntBitAnd = "int.bit_and"(Int, Int) -> Int;
    IntBitOr = "int.bit_or"(Int, Int) -> Int;
    IntBitXor = "int.bit_xor"(Int, Int) -> Int;
    IntShl = "int.shl"(Int, Int) -> Int;
    IntShr = "int.shr"(Int, Int) -> Int;
    // Decimal text: `{}`, `{:e}`, `{:.n}` and `{:.ne}` of Rust, the evaluator's forms.
    F64Text = "f64.text"(F64) -> String, alloc;
    F64ExpText = "f64.exp_text"(F64) -> String, alloc;
    F64Fixed = "f64.fixed"(F64, Int) -> String, alloc;
    F64ExpFixed = "f64.exp_fixed"(F64, Int) -> String, alloc;
    // Rust's `str::parse::<f64>`: the value, and whether the text parses.
    F64Parse = "f64.parse"(String) -> F64;
    F64Parses = "f64.parses"(String) -> Bool;
    // Unicode scalar values.
    CharCode = "char.code"(Char) -> Int;
    // The scalar value `n`; callers check that it is one.
    CharFrom = "char.from"(Int) -> Char;
    CharIsWhitespace = "char.is_whitespace"(Char) -> Bool;
    CharIsXidStart = "char.is_xid_start"(Char) -> Bool;
    CharIsXidContinue = "char.is_xid_continue"(Char) -> Bool;
    CharIsAlphabetic = "char.is_alphabetic"(Char) -> Bool;
    CharIsNumeric = "char.is_numeric"(Char) -> Bool;
    CharIsAlphanumeric = "char.is_alphanumeric"(Char) -> Bool;
    CharIsUppercase = "char.is_uppercase"(Char) -> Bool;
    CharIsLowercase = "char.is_lowercase"(Char) -> Bool;
    // UTF-8 bytes. `str.byte` reads byte `i` (callers check the bounds),
    // `str.from_bytes` builds a string from valid UTF-8 and `str.bytes`
    // copies the bytes `start..<end` (callers keep char boundaries).
    StrByte = "str.byte"(String, Int) -> Int;
    StrFromBytes = "str.from_bytes"(Bytes) -> String, alloc;
    StrBytes = "str.bytes"(String, Int, Int) -> String, alloc;
    StrUpper = "str.upper"(String) -> String, alloc;
    StrLower = "str.lower"(String) -> String, alloc;
    // Structural equality, the total order of `Map` and `Set` keys, and the
    // top-level text of `print` for any value without functions.
    ValueEq = "value.eq"(Any, Any) -> Bool;
    ValueCmp = "value.cmp"(Any, Any) -> Int;
    ValueText = "value.text"(Any) -> String, alloc;
    // Whether a container holding the operand, one level deeper, stays
    // within `VALUE_DEPTH_LIMIT` (`SHK-R005`), for any type: a function
    // or trait object counts no depth.
    ValueNests = "value.nests"(Any) -> Bool;
    // The code and message of the trap that ends the block: `SHK-Rnnn`,
    // a space, then the text.
    TrapText = "trap.text"(String) -> Unit, record;
    // Host-boundary operations for browser and edge interop (ADR 0290):
    // RFC 8259 JSON parsing/quoting, regex execution, and cryptographic
    // primitives. All are marked `alloc` (`MayTrap(Resource)`) so they
    // are never speculated and preserve host-tape ordering.
    JsonParse = "json.parse"(String) -> Int, alloc;
    JsonError = "json.error"() -> String, alloc;
    JsonNextTag = "json.next_tag"() -> Int, alloc;
    JsonNextInt = "json.next_int"() -> Int, alloc;
    JsonNextF64 = "json.next_f64"() -> F64, alloc;
    JsonNextStr = "json.next_str"() -> String, alloc;
    JsonQuoteString = "json.quote_string"(String) -> String, alloc;
    RegexExec = "regex.exec"(Int, String, String, String, Int) -> Int, alloc;
    RegexInt = "regex.int"() -> Int, alloc;
    RegexStr = "regex.str"() -> String, alloc;
    CryptoExec = "crypto.exec"(Int, Bytes, Bytes, Bytes, Bytes, Int) -> Int, alloc;
    CryptoBytes = "crypto.bytes"() -> Bytes, alloc;
    CryptoError = "crypto.error"() -> String, alloc;
    ProviderCall = "provider.call"(Bytes) -> Bytes, alloc;
}

impl Intrinsic {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|i| i.name() == name)
    }

    pub fn arity(self) -> usize {
        self.kinds().0.len()
    }

    /// The operand types and result type, with `any` for every generic
    /// position; `None` when the operands do not fit.
    pub fn signature(self, any: &IrTy) -> (Vec<IrTy>, IrTy) {
        let (ps, r) = self.kinds();
        let ty = |k: Kind| match k {
            Kind::Unit => IrTy::Unit,
            Kind::Int => IrTy::Int,
            Kind::Bool => IrTy::Bool,
            Kind::F64 => IrTy::F64,
            Kind::Char => IrTy::Char,
            Kind::String => IrTy::String,
            Kind::Bytes => IrTy::Array(Box::new(IrTy::Int)),
            Kind::Any => any.clone(),
        };
        (ps.iter().map(|k| ty(*k)).collect(), ty(r))
    }

    /// Whether operand 0 fixes the type `T` of the generic positions.
    pub fn generic(self) -> bool {
        self.kinds().0.first() == Some(&Kind::Any)
    }

    /// Whether `T` must not contain functions (`value.eq`, `value.cmp`,
    /// `value.text`); `value.nests` takes any type.
    pub fn structural(self) -> bool {
        self.generic() && self != Self::ValueNests
    }
}

/// Whether `t` contains a function, environment or trait object, which
/// `value.eq`, `value.cmp` and `value.text` do not accept. `adts` gives
/// the field types of ADT instances.
pub fn opaque(adts: &[super::Adt], t: &IrTy) -> bool {
    fn go(adts: &[super::Adt], t: &IrTy, seen: &mut Vec<IrTy>) -> bool {
        match t {
            IrTy::Function(..) | IrTy::Environment(_) | IrTy::Dyn(..) | IrTy::Param(_) => true,
            IrTy::Never => true,
            IrTy::Array(e) | IrTy::Slice(e) => go(adts, e, seen),
            IrTy::Adt(id, args) => {
                if seen.contains(t) {
                    return false;
                }
                seen.push(t.clone());
                let Some(adt) = adts.get(id.0) else {
                    return true;
                };
                let fields: Vec<&super::Field> = match &adt.shape {
                    super::Shape::Record(fs) => fs.iter().collect(),
                    super::Shape::Enum(vs) => vs.iter().flat_map(|(_, fs)| fs).collect(),
                };
                fields
                    .into_iter()
                    .any(|f| go(adts, &super::subst(&f.ty, args), seen))
            }
            _ => false,
        }
    }
    go(adts, t, &mut vec![])
}

impl Intrinsic {
    /// Property bit in the generated Unicode change points (ADR 0304).
    pub fn xid_bit(self) -> Option<u32> {
        match self {
            Self::CharIsXidStart => Some(1),
            Self::CharIsXidContinue => Some(2),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_are_unique() {
        for i in Intrinsic::ALL {
            assert_eq!(Intrinsic::from_name(i.name()), Some(*i));
        }
        let mut names: Vec<_> = Intrinsic::ALL.iter().map(|i| i.name()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Intrinsic::ALL.len());
        assert!(Intrinsic::ValueEq.generic() && !Intrinsic::F64Add.generic());
        assert!(Intrinsic::ValueText.allocates() && !Intrinsic::F64Add.allocates());
        assert!(Intrinsic::TrapText.records() && !Intrinsic::TrapText.allocates());
        assert_eq!(
            crate::ir::core::Op::Intrinsic(Intrinsic::TrapText, vec![]).behavior(),
            crate::ir::core::Behavior::Effectful
        );
    }
}
