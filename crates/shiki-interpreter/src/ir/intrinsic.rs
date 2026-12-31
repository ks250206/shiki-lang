//! Primitive operations of `F64`, `Char` and strings in Core (ADR 0288).
//!
//! An intrinsic is one closed operation with a fixed name, a fixed number
//! of operands and either a fixed signature or one of the few generic
//! forms over any closed value type (`value.eq`, `value.cmp`,
//! `value.text`) or any type (`value.nests`). Tensor map and AD apply verified closures synchronously. Everything built
//! from these, such as `Map`, `Set`, iterators and most string methods, is
//! ordinary Core lowered from the WasmGC prelude (`std.wasmgc_prelude`).
use super::IrTy;

macro_rules! intrinsics {
    ($($variant:ident = $name:literal ($($p:ident),*) -> $r:ident $(, $b:ident)?;)*) => {
        /// The intrinsic operations, in their canonical (dump) order.
        #[derive(serde::Serialize, serde::Deserialize, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Intrinsic {
            $($variant,)*
            /// A checked JS adapter import. Local to the emitter, never part
            /// of the portable Core wire format or the name lookup table.
            #[serde(skip)]
            Js(super::EffectOpId),
        }

        impl Intrinsic {
            /// Every intrinsic in declaration order.
            pub const ALL: &'static [Intrinsic] = &[$(Intrinsic::$variant,)*];

            /// The canonical spelling of the dump (`f64.add`).
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name,)*
                    Self::Js(_) => "$js",
                }
            }

            /// Operand kinds and result kind.
            fn kinds(self) -> (&'static [Kind], Kind) {
                match self {
                    Self::Js(_) => (&[],Kind::Unit),
                    $(Self::$variant => (&[$(Kind::$p),*], Kind::$r),)*
                }
            }

            /// Whether the operation allocates (`resource`).
            pub fn allocates(self) -> bool {
                match self {
                    Self::Js(_) => true,
                    $(Self::$variant => false $(|| stringify!($b) == "alloc")?,)*
                }
            }

            /// Whether the operation records state for a later instruction
            /// (`Effectful`: ordered and never deleted, even when unused).
            pub fn records(self) -> bool {
                match self {
                    Self::Js(_) => true,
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
    Octets,
    Any,
    Dynamic,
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
    // Total word operations. The source-level guards in Native lowering
    // own the trap spans. Even unguarded Core uses divisor 1 for zero.
    IntWrappingAdd = "int.wrapping_add"(Int, Int) -> Int;
    IntWrappingSub = "int.wrapping_sub"(Int, Int) -> Int;
    IntWrappingMul = "int.wrapping_mul"(Int, Int) -> Int;
    IntUmulhi = "int.umulhi"(Int, Int) -> Int;
    IntUdiv = "int.udiv"(Int, Int) -> Int;
    IntUrem = "int.urem"(Int, Int) -> Int;
    IntUshr = "int.ushr"(Int, Int) -> Int;
    IntPopcnt = "int.popcnt"(Int) -> Int;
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
    // Declaration-order index of a unit enum key.
    EnumOrdinal = "enum.ordinal"(Any) -> Int;
    // Structural equality, the total order by declaration, that of `Map` and
    // `Set` keys by the names of variants and fields (ADR 0104), and the
    // top-level text of `print` for any value without functions. They recurse
    // with the value, so they use the stack as a resource and can trap.
    ValueEq = "value.eq"(Any, Any) -> Bool, alloc;
    ValueCmp = "value.cmp"(Any, Any) -> Int, alloc;
    ValueKey = "value.key"(Any, Any) -> Int, alloc;
    ValueText = "value.text"(Any) -> String, alloc;
    // `value.text` of a printed value, given the answer of `Console.route`.
    // For 2, a capture, it may stop anywhere past 64 KiB: the capture
    // refuses the text, and a value can share parts and be much larger.
    ConsoleText = "console.text"(Any, Int) -> String, alloc;
    // Whether a container holding the operand, one level deeper, stays
    // within `VALUE_DEPTH_LIMIT` (`SHK-R005`), for any type: a function
    // or trait object counts no depth.
    ValueNests = "value.nests"(Any) -> Bool;
    // The code and message of the trap that ends the block: `SHK-Rnnn`,
    // a space, then the text.
    TrapText = "trap.text"(String) -> Unit, record;
    // One or more `Array[T]` joined in order, allocated once (ADR 0359).
    // The operands are separate, so no `Array[Array[T]]` adds a level of
    // value depth.
    ArrayFlatten = "array.flatten"(Any) -> Any, alloc;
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
    // ADR 0338. Dependent signatures are checked by scientific::valid.
    TensorFromArray = "tensor.from_array"(Dynamic) -> Dynamic, record;
    TensorZeros = "tensor.zeros"() -> Dynamic, record;
    TensorOnes = "tensor.ones"() -> Dynamic, record;
    TensorFilled = "tensor.filled"(Dynamic) -> Dynamic, record;
    TensorReshape = "tensor.reshape"(Dynamic) -> Dynamic, record;
    TensorItem = "tensor.item"(Dynamic) -> Dynamic, record;
    TensorData = "tensor.data"(Dynamic) -> Dynamic, record;
    TensorShape = "tensor.shape"(Dynamic) -> Dynamic, record;
    TensorSum = "tensor.sum"(Dynamic) -> Dynamic, record;
    TensorMax = "tensor.max"(Dynamic) -> Dynamic, record;
    TensorMean = "tensor.mean"(Dynamic) -> Dynamic, record;
    TensorRowSum = "tensor.row_sum"(Dynamic) -> Dynamic, record;
    TensorRowMean = "tensor.row_mean"(Dynamic) -> Dynamic, record;
    TensorRowMax = "tensor.row_max"(Dynamic) -> Dynamic, record;
    TensorSoftmax = "tensor.softmax"(Dynamic) -> Dynamic, record;
    TensorMatmul = "tensor.matmul"(Dynamic, Dynamic) -> Dynamic, record;
    TensorMatmulBias = "tensor.matmul_bias"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    TensorMatmulBiasRelu = "tensor.matmul_bias_relu"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    TensorMatmulBiasTanh = "tensor.matmul_bias_tanh"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    TensorAddRelu = "tensor.add_relu"(Dynamic, Dynamic) -> Dynamic, record;
    TensorAddTanh = "tensor.add_tanh"(Dynamic, Dynamic) -> Dynamic, record;
    TensorMulAdd = "tensor.mul_add"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    TensorMulAddRelu = "tensor.mul_add_relu"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    TensorAddBias = "tensor.add_bias"(Dynamic, Dynamic) -> Dynamic, record;
    TensorTranspose = "tensor.transpose"(Dynamic) -> Dynamic, record;
    TensorRelu = "tensor.relu"(Dynamic) -> Dynamic, record;
    TensorTanh = "tensor.tanh"(Dynamic) -> Dynamic, record;
    TensorExp = "tensor.exp"(Dynamic) -> Dynamic, record;
    TensorLog = "tensor.log"(Dynamic) -> Dynamic, record;
    TensorSqrt = "tensor.sqrt"(Dynamic) -> Dynamic, record;
    TensorStopGradient = "tensor.stop_gradient"(Dynamic) -> Dynamic, record;
    TensorMap = "tensor.map"(Dynamic, Dynamic) -> Dynamic, record;
    TensorAdd = "tensor.add"(Dynamic, Dynamic) -> Dynamic, record;
    TensorSub = "tensor.sub"(Dynamic, Dynamic) -> Dynamic, record;
    TensorMul = "tensor.mul"(Dynamic, Dynamic) -> Dynamic, record;
    TensorDiv = "tensor.div"(Dynamic, Dynamic) -> Dynamic, record;
    TensorNeg = "tensor.neg"(Dynamic) -> Dynamic, record;
    TensorLeastSquares = "tensor.least_squares"(Dynamic, Dynamic) -> Dynamic, record;
    TensorSolve = "tensor.solve"(Dynamic, Dynamic) -> Dynamic, record;
    AdGrad = "ad.grad"(Dynamic, Dynamic) -> Dynamic, record;
    AdValueAndGrad = "ad.value_and_grad"(Dynamic, Dynamic) -> Dynamic, record;
    AdHvp = "ad.hvp"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    AdSecondDerivative = "ad.second_derivative"(Dynamic, Dynamic) -> Dynamic, record;
    JsonEncode = "Json.encode"(Dynamic) -> Dynamic, record;
    JsonDecode = "Json.decode"(Dynamic) -> Dynamic, record;
    CnnBatch = "Cnn.batch"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnInitialize = "Cnn.initialize"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnValidate = "Cnn.validate"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnForward = "Cnn.forward"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnBackward = "Cnn.backward"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnBackwardMse = "Cnn.backward_mse"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnTrain = "Cnn.train"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnTrainRegression = "Cnn.train_regression"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnCrossEntropy = "Cnn.cross_entropy"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    CnnOnnx = "Cnn.onnx"(Dynamic, Dynamic) -> Dynamic, record;
    AiQuantizeI8 = "Ai.quantize_i8"(Dynamic) -> Dynamic, record;
    AiMultiHead = "Ai.multi_head"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    AiLogits = "Ai.logits"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    AiLogitsI8 = "Ai.logits_i8"(Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    SafetensorsSaveCnn = "Safetensors.save_cnn"(Dynamic, Dynamic) -> Dynamic, record;
    SafetensorsLoadCnn = "Safetensors.load_cnn"(Dynamic) -> Dynamic, record;
    SafetensorsLoad = "Safetensors.load"(Dynamic, Dynamic) -> Dynamic, record;
    RandomUniform = "Random.uniform"(Dynamic, Dynamic) -> Dynamic, record;
    RandomIntegers = "Random.integers"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomNormal = "Random.normal"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomBernoulli = "Random.bernoulli"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomSampleIndices = "Random.sample_indices"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomNextU64 = "Random.next_u64"(Dynamic) -> Dynamic, record;
    RandomNextF64 = "Random.next_f64"(Dynamic) -> Dynamic, record;
    RandomNextInt = "Random.next_int"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomNextRange = "Random.next_range"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomNextNormal = "Random.next_normal"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomNextBernoulli = "Random.next_bernoulli"(Dynamic, Dynamic) -> Dynamic, record;
    RandomNextExponential = "Random.next_exponential"(Dynamic, Dynamic) -> Dynamic, record;
    RandomNextPoisson = "Random.next_poisson"(Dynamic, Dynamic) -> Dynamic, record;
    RandomNextWeighted = "Random.next_weighted"(Dynamic, Dynamic) -> Dynamic, record;
    RandomFillUniform = "Random.fill_uniform"(Dynamic, Dynamic) -> Dynamic, record;
    RandomFillIntegers = "Random.fill_integers"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillNormal = "Random.fill_normal"(Dynamic, Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillBernoulli = "Random.fill_bernoulli"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillExponential = "Random.fill_exponential"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillPoisson = "Random.fill_poisson"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillWeighted = "Random.fill_weighted"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    RandomFillSampleIndices = "Random.fill_sample_indices"(Dynamic, Dynamic, Dynamic) -> Dynamic, record;
    DenseFilled = "dense.filled"(Int,Int) -> Octets, alloc;
    DenseNew = "dense.new"(Int) -> Octets, alloc;
    DenseLen = "dense.len"(Octets) -> Int, alloc;
    DenseAt = "dense.at"(Octets,Int) -> Int, alloc;
    DenseSlice = "dense.slice"(Octets,Int,Int) -> Octets, alloc;
    DensePush = "dense.push"(Octets,Int,Int) -> Octets, alloc;
    DenseExtend = "dense.extend"(Octets,Int,Octets) -> Octets, alloc;
    DenseUtf8 = "dense.utf8"(String) -> Octets, alloc;
    DenseValidUtf8 = "dense.valid_utf8"(Octets) -> Bool, alloc;
    DenseText = "dense.text"(Octets) -> String, alloc;
    DenseArray = "dense.array"(Octets) -> Bytes, alloc;
    DensePack = "dense.pack"(Bytes) -> Octets, alloc;
    DenseExchange = "dense.exchange"(Octets) -> Octets, alloc;
    ExactBinary = "exact.binary"(String,Octets,Octets) -> Octets, alloc;
    AdStopGradient = "ad.stop_gradient"(F64) -> F64;
    // x * y + z rounded once. Only the native pipeline produces it (ADR 0486).
    F64MulAdd = "f64.mul_add"(F64, F64, F64) -> F64;
}

impl Intrinsic {
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|i| i.name() == name)
    }

    pub fn scientific(self) -> bool {
        self.kinds().1 == Kind::Dynamic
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
            Kind::Octets => IrTy::Octets,
            Kind::Bytes => IrTy::Array(Box::new(IrTy::Int)),
            Kind::Any | Kind::Dynamic => any.clone(),
        };
        (ps.iter().map(|k| ty(*k)).collect(), ty(r))
    }

    /// Whether operand 0 fixes the type `T` of the generic positions.
    pub fn generic(self) -> bool {
        self.kinds().0.first() == Some(&Kind::Any)
    }

    /// Whether `T` must not contain functions (`value.eq`, `value.cmp`,
    /// `value.text`); `value.nests` takes any type, and `array.flatten` any
    /// array of arrays.
    pub fn structural(self) -> bool {
        self.generic() && !matches!(self, Self::ValueNests | Self::ArrayFlatten)
    }
}

/// Whether `t` contains a function, environment or trait object, which
/// `value.eq`, `value.cmp` and `value.text` do not accept. `adts` gives
/// the field types of ADT instances.
///
/// `path` holds the declarations around `t`. The fields of one that contains
/// itself at other arguments, such as `Nest[Array[T]]`, are already being
/// checked, so only the arguments are new. Its instances have no end.
pub fn opaque(adts: &[super::Adt], t: &IrTy) -> bool {
    opaque_for(adts, t, true)
}

// On JS a Never field can only occur in an unselected variant.
pub(super) fn opaque_for(adts: &[super::Adt], t: &IrTy, never: bool) -> bool {
    fn go(
        adts: &[super::Adt],
        t: &IrTy,
        seen: &mut Vec<IrTy>,
        path: &mut Vec<super::AdtId>,
        never: bool,
    ) -> bool {
        match t {
            IrTy::Function(..) | IrTy::Environment(_) | IrTy::Dyn(..) | IrTy::Param(_) => true,
            IrTy::Never => never,
            IrTy::Array(e) | IrTy::Slice(e) => go(adts, e, seen, path, never),
            IrTy::Adt(id, args) => {
                if seen.contains(t) {
                    return false;
                }
                if path.contains(id) {
                    return args.iter().any(|t| go(adts, t, seen, path, never));
                }
                seen.push(t.clone());
                let Some(adt) = adts.get(id.0) else {
                    return true;
                };
                let fields: Vec<&super::Field> = match &adt.shape {
                    super::Shape::Record(fs) => fs.iter().collect(),
                    super::Shape::Enum(vs) => vs.iter().flat_map(|(_, fs)| fs).collect(),
                };
                path.push(*id);
                let found = fields
                    .into_iter()
                    .any(|f| go(adts, &super::subst(&f.ty, args), seen, path, never));
                path.pop();
                found
            }
            _ => false,
        }
    }
    go(adts, t, &mut vec![], &mut vec![], never)
}

impl Intrinsic {
    /// Operations implemented by the packed byte and shared prelude
    /// helpers in the synchronous ECMAScript runtime.
    pub fn js_byte_helper(self) -> bool {
        use Intrinsic::*;
        matches!(
            self,
            DenseNew
                | DenseFilled
                | DenseLen
                | DenseAt
                | DenseSlice
                | DensePush
                | DenseExtend
                | DenseUtf8
                | DenseValidUtf8
                | DenseText
                | DenseArray
                | DensePack
                | ValueText
                | ValueEq
                | ValueCmp
                | ValueKey
                | ValueNests
                | TrapText
                | StrBytes
                | StrByte
                | StrFromBytes
                | CharCode
                | CharFrom
                | IntBitAnd
                | IntBitOr
                | IntBitXor
                | IntShl
                | IntShr
        )
    }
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
