//! `F64`, `Char`, string and structural intrinsics (ADR 0288). Native
//! Wasm instructions where they compute the evaluator's bits, otherwise a
//! generated helper or one of the `math` and `take` host imports.
use super::*;
use crate::ir::intrinsic::Intrinsic as N;
use ValType::F64;

/// Operation codes of the `math` host import, shared with the runner.
pub(super) mod host {
    pub const REM: i32 = 0;
    pub const POW: i32 = 1;
    pub const ATAN2: i32 = 2;
    pub const HYPOT: i32 = 3;
    pub const SIN: i32 = 4;
    pub const COS: i32 = 5;
    pub const TAN: i32 = 6;
    pub const ASIN: i32 = 7;
    pub const ACOS: i32 = 8;
    pub const ATAN: i32 = 9;
    pub const EXP: i32 = 10;
    pub const LN: i32 = 11;
    pub const LOG10: i32 = 12;
    pub const LOG2: i32 = 13;
    pub const SINH: i32 = 14;
    pub const COSH: i32 = 15;
    pub const TANH: i32 = 16;
    pub const CBRT: i32 = 17;
    /// The captured text as `str::parse::<f64>`, NaN when it fails.
    pub const PARSE: i32 = 32;
    /// 1 when the captured text parses, else 0.
    pub const PARSES: i32 = 33;
    /// Convert the captured text in place. 1 over the text limit, with the
    /// text of the next trap recorded (ADR 0354).
    pub const UPPER: i32 = 34;
    pub const LOWER: i32 = 35;
    /// Unicode properties of the scalar value `a`: 1 or 0.
    pub const WHITESPACE: i32 = 64;
    pub const XID_START: i32 = 70;
    pub const XID_CONTINUE: i32 = 71;
    pub const ALPHABETIC: i32 = 65;
    pub const NUMERIC: i32 = 66;
    pub const ALPHANUMERIC: i32 = 67;
    pub const UPPERCASE: i32 = 68;
    pub const LOWERCASE: i32 = 69;
}

/// `print` kinds of ADR 0288, after the ADR 0283 kinds 0–6.
pub(super) const KIND_F64: i32 = 7;
pub(super) const KIND_CHAR: i32 = 8;
/// Kind 7 operations past the fixed digits `2 + n`: a quantity's magnitude
/// and `{:.ne}` as `64 + n`.
pub(super) const F64_MAGNITUDE: i32 = 32;
const F64_EXP_FIXED: i32 = 64;
const KIND_CAPTURE: i32 = 9;
/// The captured text is the code and message of the next trap.
const KIND_TRAP: i32 = 11;

fn unary_host(i: N) -> Option<i32> {
    use host::*;
    Some(match i {
        N::F64Sin => SIN,
        N::F64Cos => COS,
        N::F64Tan => TAN,
        N::F64Asin => ASIN,
        N::F64Acos => ACOS,
        N::F64Atan => ATAN,
        N::F64Exp => EXP,
        N::F64Ln => LN,
        N::F64Log10 => LOG10,
        N::F64Log2 => LOG2,
        N::F64Sinh => SINH,
        N::F64Cosh => COSH,
        N::F64Tanh => TANH,
        N::F64Cbrt => CBRT,
        _ => return None,
    })
}

fn char_host(i: N) -> Option<i32> {
    use host::*;
    Some(match i {
        N::CharIsWhitespace => WHITESPACE,
        N::CharIsXidStart => XID_START,
        N::CharIsXidContinue => XID_CONTINUE,
        N::CharIsAlphabetic => ALPHABETIC,
        N::CharIsNumeric => NUMERIC,
        N::CharIsAlphanumeric => ALPHANUMERIC,
        N::CharIsUppercase => UPPERCASE,
        N::CharIsLowercase => LOWERCASE,
        _ => return None,
    })
}

/// Exact host imports required by a Core IR program (ADR 0288, ADR 0290).
#[derive(Default, Clone, Copy)]
pub(super) struct HostNeeds {
    pub math: bool,
    pub take: bool,
    pub print_str: bool,
    pub take_str: bool,
    pub js_from_u16: bool,
    pub js_into_u16: bool,
    pub json_parse: bool,
    pub json_quote: bool,
    pub json_next_tag: bool,
    pub json_next_int: bool,
    pub json_next_f64: bool,
    pub json_next_str: bool,
    pub json_error: bool,
    pub regex: bool,
    pub crypto: bool,
}

fn contains_string(p: &crate::ir::Program<core::Function>, ty: &IrTy) -> bool {
    // As in `ir::intrinsic::opaque`, `path` ends polymorphic recursion.
    fn go(
        p: &crate::ir::Program<core::Function>,
        t: &IrTy,
        seen: &mut Vec<IrTy>,
        path: &mut Vec<ir::AdtId>,
    ) -> bool {
        match t {
            IrTy::String | IrTy::StrView => true,
            IrTy::Array(e) | IrTy::Slice(e) => go(p, e, seen, path),
            IrTy::Adt(id, args) => {
                if seen.contains(t) {
                    return false;
                }
                if path.contains(id) {
                    return args.iter().any(|t| go(p, t, seen, path));
                }
                seen.push(t.clone());
                let Some(adt) = p.adts.get(id.0) else {
                    return false;
                };
                path.push(*id);
                let found = match &adt.shape {
                    ir::Shape::Record(fs) => fs
                        .iter()
                        .any(|f| go(p, &ir::subst(&f.ty, args), seen, path)),
                    ir::Shape::Enum(vs) => vs
                        .iter()
                        .flat_map(|(_, fs)| fs.iter())
                        .any(|f| go(p, &ir::subst(&f.ty, args), seen, path)),
                };
                path.pop();
                found
            }
            _ => false,
        }
    }
    go(p, ty, &mut vec![], &mut vec![])
}

/// Compute the exact capability-gated host imports `p` reaches.
pub(super) fn host_needs(
    p: &crate::ir::Program<core::Function>,
    main: usize,
    options: EmitOptions,
) -> HostNeeds {
    let mut n = HostNeeds::default();
    let mut prints_string = false;
    let mut uses_capture_take = false;

    // `main() -> Result[_, E]` prints `E` on `Err`.
    if let IrTy::Adt(id, args) = &p.functions[main].signature.result
        && p.adts[id.0].item.name == "Result"
        && let Some(err_ty) = args.get(1)
        && contains_string(p, err_ty)
    {
        prints_string = true;
    }

    for f in &p.functions {
        let mut def_tys = std::collections::HashMap::new();
        for b in &f.blocks {
            for d in b
                .params
                .iter()
                .chain(b.instructions.iter().map(|i| &i.result))
            {
                def_tys.insert(d.id, &d.ty);
            }
        }
        for b in &f.blocks {
            for i in &b.instructions {
                match &i.op {
                    Op::Perform(_, args) => {
                        prints_string |= args
                            .iter()
                            .any(|arg| def_tys.get(arg).is_some_and(|ty| contains_string(p, ty)));
                    }
                    Op::Intrinsic(k, args) => {
                        n.math |= matches!(
                            k,
                            N::F64Rem
                                | N::F64Pow
                                | N::F64Atan2
                                | N::F64Hypot
                                | N::F64Parse
                                | N::F64Parses
                                | N::StrUpper
                                | N::StrLower
                        ) || unary_host(*k).is_some()
                            || char_host(*k).is_some();
                        uses_capture_take |= matches!(
                            k,
                            N::F64Text
                                | N::F64ExpText
                                | N::F64Fixed
                                | N::F64ExpFixed
                                | N::StrUpper
                                | N::StrLower
                                | N::ValueText
                        );
                        if matches!(
                            k,
                            N::F64Parse | N::F64Parses | N::StrUpper | N::StrLower | N::TrapText
                        ) {
                            prints_string = true;
                        }
                        if *k == N::ValueText
                            && let Some(a0) = args.first()
                            && let Some(ty) = def_tys.get(a0)
                            && contains_string(p, ty)
                        {
                            prints_string = true;
                        }
                        match k {
                            N::JsonParse => n.json_parse = true,
                            N::JsonError => n.json_error = true,
                            N::JsonNextTag => n.json_next_tag = true,
                            N::JsonNextInt => n.json_next_int = true,
                            N::JsonNextF64 => n.json_next_f64 = true,
                            N::JsonNextStr => n.json_next_str = true,
                            N::JsonQuoteString => n.json_quote = true,
                            N::RegexExec | N::RegexInt | N::RegexStr => n.regex = true,
                            N::CryptoExec | N::CryptoBytes | N::CryptoError => n.crypto = true,
                            _ => {}
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    if options.js_string_builtins {
        n.print_str = prints_string;
        n.take_str = uses_capture_take;
        n.take = false;
        n.js_from_u16 = n.print_str || n.json_parse || n.json_quote || n.regex;
        n.js_into_u16 =
            n.take_str || n.json_next_str || n.json_error || n.json_quote || n.regex || n.crypto;
    } else {
        n.print_str = false;
        n.take_str = false;
        n.take = uses_capture_take
            || n.json_next_str
            || n.json_error
            || n.json_quote
            || n.regex
            || n.crypto;
        n.js_from_u16 = false;
        n.js_into_u16 = false;
    }
    n
}

fn capture() -> [Instruction<'static>; 4] {
    [
        I32Const(0),
        I32Const(KIND_CAPTURE),
        I64Const(0),
        Call(PRINT),
    ]
}

impl Body<'_> {
    pub(super) fn intrinsic(
        &mut self,
        i: N,
        args: &[ValueId],
        d: &core::Definition,
    ) -> Result<(), Unsupported> {
        let span = d.span;
        let arg = |s: &Self, k: usize| s.get(args[k]);
        let binary = |s: &mut Self, op: Instruction<'static>| {
            s.put([arg(s, 0), arg(s, 1), op]);
        };
        match i {
            N::AdStopGradient => self.put([arg(self, 0)]),
            N::F64Bits => self.put([arg(self, 0), I64ReinterpretF64]),
            N::F64FromBits => self.put([arg(self, 0), F64ReinterpretI64]),
            N::F64Add => binary(self, F64Add),
            N::F64Sub => binary(self, F64Sub),
            N::F64Mul => binary(self, F64Mul),
            N::F64Div => binary(self, F64Div),
            N::F64ToF32 => self.put([arg(self, 0), F32DemoteF64, F64PromoteF32]),
            N::F64Neg => self.put([arg(self, 0), F64Neg]),
            N::F64Abs => self.put([arg(self, 0), F64Abs]),
            N::F64Sqrt => self.put([arg(self, 0), F64Sqrt]),
            N::F64Floor => self.put([arg(self, 0), F64Floor]),
            N::F64Ceil => self.put([arg(self, 0), F64Ceil]),
            N::F64Trunc => self.put([arg(self, 0), F64Trunc]),
            N::F64IsNan => self.put([arg(self, 0), arg(self, 0), F64Ne]),
            N::F64IsInfinite => self.put([
                arg(self, 0),
                F64Abs,
                F64Const(Ieee64::from(f64::INFINITY)),
                F64Eq,
            ]),
            N::F64IsFinite => self.put([
                arg(self, 0),
                F64Abs,
                F64Const(Ieee64::from(f64::INFINITY)),
                F64Lt,
            ]),
            N::IntToF64 => self.put([arg(self, 0), F64ConvertI64S]),
            N::F64ToInt => self.put([arg(self, 0), I64TruncSatF64S]),
            N::IntBitAnd => binary(self, I64And),
            N::IntBitOr => binary(self, I64Or),
            N::IntBitXor => binary(self, I64Xor),
            N::IntShl => binary(self, I64Shl),
            N::IntShr => binary(self, I64ShrS),
            N::F64Rem | N::F64Pow | N::F64Atan2 | N::F64Hypot => {
                let op = match i {
                    N::F64Rem => host::REM,
                    N::F64Pow => host::POW,
                    N::F64Atan2 => host::ATAN2,
                    _ => host::HYPOT,
                };
                self.put([
                    I32Const(op),
                    arg(self, 0),
                    arg(self, 1),
                    Call(self.extra.host.math.unwrap()),
                ]);
            }
            N::F64Round | N::F64Min | N::F64Max | N::F64Powi => {
                let f = self.float_helper(i);
                let n = i.arity();
                for k in 0..n {
                    self.put([arg(self, k)]);
                }
                self.put([Call(f)]);
            }
            N::F64Text | N::F64ExpText | N::F64Fixed | N::F64ExpFixed => {
                self.put(capture());
                match i {
                    N::F64Text => self.put([I32Const(0)]),
                    N::F64ExpText => self.put([I32Const(1)]),
                    N::F64ExpFixed => {
                        self.put([I32Const(F64_EXP_FIXED), arg(self, 1), I32WrapI64, I32Add])
                    }
                    // Callers keep the digits small and nonnegative.
                    _ => self.put([I32Const(2), arg(self, 1), I32WrapI64, I32Add]),
                }
                self.put([
                    I32Const(KIND_F64),
                    arg(self, 0),
                    I64ReinterpretF64,
                    Call(PRINT),
                ]);
                let take = self.take();
                self.put([Call(take)]);
            }
            N::F64Parse | N::F64Parses => {
                self.put(capture());
                let show = self.printer(&IrTy::String, span)?;
                self.put([arg(self, 0), I32Const(0), Call(show)]);
                let op = if i == N::F64Parse {
                    host::PARSE
                } else {
                    host::PARSES
                };
                self.put([
                    I32Const(op),
                    F64Const(Ieee64::from(0.0)),
                    F64Const(Ieee64::from(0.0)),
                    Call(self.extra.host.math.unwrap()),
                ]);
                if i == N::F64Parses {
                    self.put([F64Const(Ieee64::from(0.0)), F64Ne]);
                }
            }
            N::CharCode => self.put([arg(self, 0), I64ExtendI32U]),
            N::CharFrom => self.put([arg(self, 0), I32WrapI64]),
            op if op.name().starts_with("dense.") && op != N::DenseExchange => {
                let f = self.dense_helper(op);
                for k in 0..i.arity() {
                    self.put([arg(self, k)]);
                }
                self.put([Call(f)]);
            }
            N::StrByte => self.put([
                arg(self, 0),
                arg(self, 1),
                I32WrapI64,
                ArrayGetU(self.table.index(&IrTy::String).unwrap()),
                I64ExtendI32U,
            ]),
            N::StrFromBytes | N::StrBytes => {
                let f = self.string_helper(i, self.locals[&args[0]].1)?;
                for k in 0..i.arity() {
                    self.put([arg(self, k)]);
                }
                self.put([Call(f)]);
            }
            N::StrUpper | N::StrLower => {
                self.put(capture());
                let show = self.printer(&IrTy::String, span)?;
                let op = if i == N::StrUpper {
                    host::UPPER
                } else {
                    host::LOWER
                };
                self.put([
                    arg(self, 0),
                    I32Const(0),
                    Call(show),
                    I32Const(op),
                    F64Const(Ieee64::from(0.0)),
                    F64Const(Ieee64::from(0.0)),
                    Call(self.extra.host.math.unwrap()),
                    F64Const(Ieee64::from(0.0)),
                    F64Ne,
                    If(Empty),
                ]);
                self.trap(span, "SHK-R007", "");
                self.put([End]);
                let take = self.take();
                self.put([Call(take)]);
            }
            N::ValueEq | N::ValueCmp | N::ValueKey => {
                let t = self.locals[&args[0]].1.clone();
                let mode = match i {
                    N::ValueEq => Comparison::Equal,
                    N::ValueCmp => Comparison::Order,
                    _ => Comparison::Key,
                };
                let f = self.structural(&t, span, mode)?;
                self.recursive_site(&t, span);
                self.put([arg(self, 0), arg(self, 1), Call(f)]);
                if i != N::ValueEq {
                    self.put([I64ExtendI32S]);
                }
            }
            N::TrapText => {
                self.put(capture());
                let show = self.printer(&IrTy::String, span)?;
                self.put([
                    arg(self, 0),
                    I32Const(0),
                    Call(show),
                    I32Const(0),
                    I32Const(KIND_TRAP),
                    I64Const(0),
                    Call(PRINT),
                    I32Const(0),
                ]);
            }
            // depth(x) + 1 <= VALUE_DEPTH_LIMIT; functions count no depth.
            N::ValueNests => {
                let t = self.locals[&args[0]].1.clone();
                if self.has_depth(&t) {
                    let depth = self.depth_fn(&t);
                    self.put([
                        arg(self, 0),
                        Call(depth),
                        I32Const(crate::VALUE_DEPTH_LIMIT as i32),
                        I32LtU,
                    ]);
                } else {
                    self.put([I32Const(1)]);
                }
            }
            N::ValueText => {
                let t = self.locals[&args[0]].1.clone();
                self.put(capture());
                let show = self.printer(&t, span)?;
                self.recursive_site(&t, span);
                self.put([arg(self, 0), I32Const(0), Call(show)]);
                let take = self.take();
                self.put([Call(take)]);
            }
            N::JsonParse => {
                if self.extra.options.js_string_builtins {
                    let to_js = self.js_string_helper();
                    self.put([
                        arg(self, 0),
                        Call(to_js),
                        Call(self.extra.host.json_parse.unwrap()),
                        I64ExtendI32S,
                    ]);
                } else {
                    self.put(capture());
                    let show = self.printer(&IrTy::String, span)?;
                    self.put([
                        arg(self, 0),
                        I32Const(0),
                        Call(show),
                        Call(self.extra.host.json_parse.unwrap()),
                        I64ExtendI32S,
                    ]);
                }
            }
            N::JsonError => {
                if self.extra.options.js_string_builtins {
                    let from_js = self.utf8_from_js_helper();
                    self.put([Call(self.extra.host.json_error.unwrap()), Call(from_js)]);
                } else {
                    let take = self.take();
                    self.put([Call(self.extra.host.json_error.unwrap()), Call(take)]);
                }
            }
            N::JsonNextTag => {
                self.put([Call(self.extra.host.json_next_tag.unwrap()), I64ExtendI32S]);
            }
            N::JsonNextInt => {
                self.put([Call(self.extra.host.json_next_int.unwrap())]);
            }
            N::JsonNextF64 => {
                self.put([Call(self.extra.host.json_next_f64.unwrap())]);
            }
            N::JsonNextStr => {
                if self.extra.options.js_string_builtins {
                    let from_js = self.utf8_from_js_helper();
                    self.put([Call(self.extra.host.json_next_str.unwrap()), Call(from_js)]);
                } else {
                    let take = self.take();
                    self.put([Call(self.extra.host.json_next_str.unwrap()), Call(take)]);
                }
            }
            N::JsonQuoteString => {
                if self.extra.options.js_string_builtins {
                    let to_js = self.js_string_helper();
                    let from_js = self.utf8_from_js_helper();
                    self.put([
                        arg(self, 0),
                        Call(to_js),
                        Call(self.extra.host.json_quote.unwrap()),
                        Call(from_js),
                    ]);
                } else {
                    self.put(capture());
                    let show = self.printer(&IrTy::String, span)?;
                    let take = self.take();
                    self.put([
                        arg(self, 0),
                        I32Const(0),
                        Call(show),
                        Call(self.extra.host.json_quote.unwrap()),
                        Drop,
                        Call(take),
                    ]);
                }
            }
            N::RegexExec => {
                if self.extra.options.js_string_builtins {
                    let to_js = self.js_string_helper();
                    self.put([
                        arg(self, 0),
                        I32WrapI64,
                        arg(self, 1),
                        Call(to_js),
                        arg(self, 2),
                        Call(to_js),
                        arg(self, 3),
                        Call(to_js),
                        arg(self, 4),
                        Call(self.extra.host.regex_exec.unwrap()),
                        I64ExtendI32S,
                    ]);
                } else {
                    let show = self.printer(&IrTy::String, span)?;
                    for k in [1, 2, 3] {
                        self.put(capture());
                        self.put([arg(self, k), I32Const(0), Call(show)]);
                    }
                    self.put([
                        arg(self, 0),
                        I32WrapI64,
                        arg(self, 4),
                        Call(self.extra.host.regex_exec.unwrap()),
                        I64ExtendI32S,
                    ]);
                }
            }
            N::RegexInt => {
                self.put([Call(self.extra.host.regex_int.unwrap())]);
            }
            N::RegexStr => {
                if self.extra.options.js_string_builtins {
                    let from_js = self.utf8_from_js_helper();
                    self.put([Call(self.extra.host.regex_str.unwrap()), Call(from_js)]);
                } else {
                    let take = self.take();
                    self.put([Call(self.extra.host.regex_str.unwrap()), Call(take)]);
                }
            }
            N::CryptoExec => {
                let bytes_ty = self.locals[&args[1]].1.clone();
                let push = self.crypto_push_bytes(&bytes_ty);
                for k in [1, 2, 3, 4] {
                    self.put([arg(self, k), Call(push)]);
                }
                self.put([
                    arg(self, 0),
                    I32WrapI64,
                    arg(self, 5),
                    Call(self.extra.host.crypto_exec.unwrap()),
                    I64ExtendI32S,
                ]);
            }
            N::CryptoBytes => {
                let bytes_ty = d.ty.clone();
                let take = self.crypto_take_bytes(&bytes_ty);
                self.put([Call(take)]);
            }
            N::CryptoError => {
                if self.extra.options.js_string_builtins {
                    let from_js = self.utf8_from_js_helper();
                    self.put([Call(self.extra.host.crypto_error.unwrap()), Call(from_js)]);
                } else {
                    let take = self.take();
                    self.put([Call(self.extra.host.crypto_error.unwrap()), Call(take)]);
                }
            }
            other => {
                if let Some(op) = unary_host(other) {
                    self.put([
                        I32Const(op),
                        arg(self, 0),
                        F64Const(Ieee64::from(0.0)),
                        Call(self.extra.host.math.unwrap()),
                    ]);
                } else if let Some(op) = char_host(other) {
                    self.put([
                        I32Const(op),
                        arg(self, 0),
                        F64ConvertI32U,
                        F64Const(Ieee64::from(0.0)),
                        Call(self.extra.host.math.unwrap()),
                        F64Const(Ieee64::from(0.0)),
                        F64Ne,
                    ]);
                } else {
                    return Err(unsupported(span, "intrinsic"));
                }
            }
        }
        // Wasm engines may choose any arithmetic NaN. Preserve raw
        // reinterpretations, including signaling NaNs, through storage.
        if matches!(
            i,
            N::F64Add | N::F64Sub | N::F64Mul | N::F64Div | N::F64Rem | N::F64Sqrt
        ) {
            let name = "canonical_arithmetic_nan";
            let helper = if let Some(&f) = self.extra.named.get(name) {
                f
            } else {
                let (f, slot) = self.reserve_helper(vec![F64], vec![F64], vec![]);
                self.extra.named.insert(name, f);
                self.fill(
                    slot,
                    vec![
                        LocalGet(0),
                        F64Const(Ieee64::new(0x7ff8_0000_0000_0000)),
                        LocalGet(0),
                        LocalGet(0),
                        F64Eq,
                        Select,
                    ],
                );
                f
            };
            self.put([Call(helper)]);
        }
        Ok(())
    }

    /// A new helper with its own signature and locals; the body is filled
    /// in later so recursive types can call it.
    fn reserve_helper(
        &mut self,
        params: Vec<ValType>,
        results: Vec<ValType>,
        locals: Vec<(u32, ValType)>,
    ) -> (u32, usize) {
        let sig = self.extra.reserve();
        self.extra.types.ty().function(params, results);
        let slot = self.extra.helpers.len();
        (self.extra.helper(sig, Function::new(locals)), slot)
    }

    fn fill(&mut self, slot: usize, ops: Vec<Instruction<'static>>) {
        for op in ops {
            self.extra.helpers[slot].1.instruction(&op);
        }
        self.extra.helpers[slot].1.instruction(&End);
    }

    /// The text captured since the last `print` kind 9, as a new string.
    fn take(&mut self) -> u32 {
        if let Some(f) = self.extra.take {
            return f;
        }
        let st = self.str_ty();
        if self.extra.options.js_string_builtins {
            let from_js = self.utf8_from_js_helper();
            let take_str = self.extra.host.take_str.unwrap();
            let (f, slot) = self.reserve_helper(vec![], vec![st], vec![]);
            self.extra.take = Some(f);
            self.fill(slot, vec![Call(take_str), Call(from_js)]);
            return f;
        }
        let s = self.table.index(&IrTy::String).unwrap();
        let host_take = self.extra.host.take.unwrap();
        // locals: 0 = string, 1 = length, 2 = index.
        let (f, slot) = self.reserve_helper(vec![], vec![st], vec![(1, nullable(st)), (2, I32)]);
        self.extra.take = Some(f);
        self.fill(
            slot,
            vec![
                I32Const(-1),
                Call(host_take),
                LocalTee(1),
                ArrayNewDefault(s),
                LocalSet(0),
                Block(Empty),
                Loop(Empty),
                LocalGet(2),
                LocalGet(1),
                I32GeU,
                BrIf(1),
                LocalGet(0),
                LocalGet(2),
                LocalGet(2),
                Call(host_take),
                ArraySet(s),
                LocalGet(2),
                I32Const(1),
                I32Add,
                LocalSet(2),
                Br(0),
                End,
                End,
                LocalGet(0),
                RefAsNonNull,
            ],
        );
        f
    }

    /// Convert a UTF-8 byte slice `(s, start, len)` to a JS string (`externref`)
    /// via `wasm:js-string.fromCharCodeArray` (ADR 0290).
    pub(super) fn js_string_slice_helper(&mut self) -> u32 {
        if let Some(f) = self.extra.to_js_slice {
            return f;
        }
        let s_ty = self.table.index(&IrTy::String).unwrap();
        let st = self.str_ty();
        let u16_ty = self.extra.u16_ty.unwrap();
        let u16_null = ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Concrete(u16_ty),
        });
        let extern_nonnull = ValType::Ref(RefType {
            nullable: false,
            heap_type: HeapType::Abstract {
                shared: false,
                ty: AbstractHeapType::Extern,
            },
        });
        let from_u16 = self.extra.host.js_from_u16.unwrap();
        // params: 0 = s, 1 = start, 2 = len
        // locals: 3 = buf, 4 = i, 5 = end, 6 = out, 7 = b0, 8 = cp
        let (f, slot) = self.reserve_helper(
            vec![st, I32, I32],
            vec![extern_nonnull],
            vec![(1, u16_null), (5, I32)],
        );
        self.extra.to_js_slice = Some(f);
        self.fill(
            slot,
            vec![
                LocalGet(2),
                ArrayNewDefault(u16_ty),
                LocalSet(3),
                LocalGet(1),
                LocalSet(4),
                LocalGet(1),
                LocalGet(2),
                I32Add,
                LocalSet(5),
                I32Const(0),
                LocalSet(6),
                Block(Empty),
                Loop(Empty),
                LocalGet(4),
                LocalGet(5),
                I32GeU,
                BrIf(1),
                LocalGet(0),
                LocalGet(4),
                ArrayGetU(s_ty),
                LocalTee(7),
                I32Const(0x80),
                I32LtU,
                If(Empty),
                LocalGet(3),
                LocalGet(6),
                LocalGet(7),
                ArraySet(u16_ty),
                LocalGet(6),
                I32Const(1),
                I32Add,
                LocalSet(6),
                LocalGet(4),
                I32Const(1),
                I32Add,
                LocalSet(4),
                Else,
                LocalGet(7),
                I32Const(0xE0),
                I32LtU,
                If(Empty),
                LocalGet(3),
                LocalGet(6),
                LocalGet(7),
                I32Const(0x1F),
                I32And,
                I32Const(6),
                I32Shl,
                LocalGet(0),
                LocalGet(4),
                I32Const(1),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(u16_ty),
                LocalGet(6),
                I32Const(1),
                I32Add,
                LocalSet(6),
                LocalGet(4),
                I32Const(2),
                I32Add,
                LocalSet(4),
                Else,
                LocalGet(7),
                I32Const(0xF0),
                I32LtU,
                If(Empty),
                LocalGet(3),
                LocalGet(6),
                LocalGet(7),
                I32Const(0x0F),
                I32And,
                I32Const(12),
                I32Shl,
                LocalGet(0),
                LocalGet(4),
                I32Const(1),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Const(6),
                I32Shl,
                I32Or,
                LocalGet(0),
                LocalGet(4),
                I32Const(2),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(u16_ty),
                LocalGet(6),
                I32Const(1),
                I32Add,
                LocalSet(6),
                LocalGet(4),
                I32Const(3),
                I32Add,
                LocalSet(4),
                Else,
                // 4-byte UTF-8 -> UTF-16 surrogate pair
                LocalGet(7),
                I32Const(0x07),
                I32And,
                I32Const(18),
                I32Shl,
                LocalGet(0),
                LocalGet(4),
                I32Const(1),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Const(12),
                I32Shl,
                I32Or,
                LocalGet(0),
                LocalGet(4),
                I32Const(2),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Const(6),
                I32Shl,
                I32Or,
                LocalGet(0),
                LocalGet(4),
                I32Const(3),
                I32Add,
                ArrayGetU(s_ty),
                I32Const(0x3F),
                I32And,
                I32Or,
                I32Const(0x10000),
                I32Sub,
                LocalSet(8),
                LocalGet(3),
                LocalGet(6),
                I32Const(0xD800),
                LocalGet(8),
                I32Const(10),
                I32ShrU,
                I32Or,
                ArraySet(u16_ty),
                LocalGet(3),
                LocalGet(6),
                I32Const(1),
                I32Add,
                I32Const(0xDC00),
                LocalGet(8),
                I32Const(0x3FF),
                I32And,
                I32Or,
                ArraySet(u16_ty),
                LocalGet(6),
                I32Const(2),
                I32Add,
                LocalSet(6),
                LocalGet(4),
                I32Const(4),
                I32Add,
                LocalSet(4),
                End,
                End,
                End,
                Br(0),
                End,
                End,
                LocalGet(3),
                I32Const(0),
                LocalGet(6),
                Call(from_u16),
            ],
        );
        f
    }

    /// Convert a whole UTF-8 WasmGC string to a JS string (`externref`).
    pub(super) fn js_string_helper(&mut self) -> u32 {
        if let Some(f) = self.extra.to_js_str {
            return f;
        }
        let st = self.str_ty();
        let extern_nonnull = ValType::Ref(RefType {
            nullable: false,
            heap_type: HeapType::Abstract {
                shared: false,
                ty: AbstractHeapType::Extern,
            },
        });
        let slice = self.js_string_slice_helper();
        let (f, slot) = self.reserve_helper(vec![st], vec![extern_nonnull], vec![]);
        self.extra.to_js_str = Some(f);
        self.fill(
            slot,
            vec![LocalGet(0), I32Const(0), LocalGet(0), ArrayLen, Call(slice)],
        );
        f
    }

    /// Convert a JS string (`externref`) into a valid UTF-8 WasmGC string via
    /// `wasm:js-string.{length, intoCharCodeArray}`. Lone surrogates are
    /// replaced with U+FFFD so WasmGC strings always remain valid UTF-8.
    pub(super) fn utf8_from_js_helper(&mut self) -> u32 {
        if let Some(f) = self.extra.from_js_str {
            return f;
        }
        let s_ty = self.table.index(&IrTy::String).unwrap();
        let st = self.str_ty();
        let u16_ty = self.extra.u16_ty.unwrap();
        let u16_null = ValType::Ref(RefType {
            nullable: true,
            heap_type: HeapType::Concrete(u16_ty),
        });
        let js_len = self.extra.host.js_length.unwrap();
        let js_into = self.extra.host.js_into_u16.unwrap();
        // params: 0 = externref
        // locals: 1 = u16_len, 2 = u16_buf, 3 = i, 4 = utf8_len, 5 = c, 6 = c2, 7 = out, 8 = pos
        let (f, slot) = self.reserve_helper(
            vec![ValType::EXTERNREF],
            vec![st],
            vec![
                (1, I32),
                (1, u16_null),
                (4, I32),
                (1, nullable(st)),
                (1, I32),
            ],
        );
        self.extra.from_js_str = Some(f);
        self.fill(
            slot,
            vec![
                LocalGet(0),
                Call(js_len),
                LocalTee(1),
                ArrayNewDefault(u16_ty),
                LocalSet(2),
                LocalGet(0),
                LocalGet(2),
                I32Const(0),
                Call(js_into),
                Drop,
                // Pass 1: count exact UTF-8 byte length.
                I32Const(0),
                LocalSet(3),
                I32Const(0),
                LocalSet(4),
                Block(Empty),
                Loop(Empty),
                LocalGet(3),
                LocalGet(1),
                I32GeU,
                BrIf(1),
                LocalGet(2),
                LocalGet(3),
                ArrayGetU(u16_ty),
                LocalTee(5),
                I32Const(0x80),
                I32LtU,
                If(Empty),
                LocalGet(4),
                I32Const(1),
                I32Add,
                LocalSet(4),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                Else,
                LocalGet(5),
                I32Const(0x800),
                I32LtU,
                If(Empty),
                LocalGet(4),
                I32Const(2),
                I32Add,
                LocalSet(4),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                Else,
                // Check valid surrogate pair (high 0xD800..0xDBFF + low 0xDC00..0xDFFF).
                I32Const(0),
                LocalSet(6),
                LocalGet(5),
                I32Const(0xFC00),
                I32And,
                I32Const(0xD800),
                I32Eq,
                If(Empty),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalGet(1),
                I32LtU,
                If(Empty),
                LocalGet(2),
                LocalGet(3),
                I32Const(1),
                I32Add,
                ArrayGetU(u16_ty),
                I32Const(0xFC00),
                I32And,
                I32Const(0xDC00),
                I32Eq,
                LocalSet(6),
                End,
                End,
                LocalGet(6),
                If(Empty),
                LocalGet(4),
                I32Const(4),
                I32Add,
                LocalSet(4),
                LocalGet(3),
                I32Const(2),
                I32Add,
                LocalSet(3),
                Else,
                // Regular BMP 3-byte char or lone surrogate -> U+FFFD (3 bytes).
                LocalGet(4),
                I32Const(3),
                I32Add,
                LocalSet(4),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                End,
                End,
                End,
                Br(0),
                End,
                End,
                // Pass 2: encode UTF-8 bytes into `out`.
                LocalGet(4),
                ArrayNewDefault(s_ty),
                LocalSet(7),
                I32Const(0),
                LocalSet(3),
                I32Const(0),
                LocalSet(8),
                Block(Empty),
                Loop(Empty),
                LocalGet(3),
                LocalGet(1),
                I32GeU,
                BrIf(1),
                LocalGet(2),
                LocalGet(3),
                ArrayGetU(u16_ty),
                LocalTee(5),
                I32Const(0x80),
                I32LtU,
                If(Empty),
                LocalGet(7),
                LocalGet(8),
                LocalGet(5),
                ArraySet(s_ty),
                LocalGet(8),
                I32Const(1),
                I32Add,
                LocalSet(8),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                Else,
                LocalGet(5),
                I32Const(0x800),
                I32LtU,
                If(Empty),
                LocalGet(7),
                LocalGet(8),
                I32Const(0xC0),
                LocalGet(5),
                I32Const(6),
                I32ShrU,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(1),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(8),
                I32Const(2),
                I32Add,
                LocalSet(8),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                Else,
                // Check valid surrogate pair; store low surrogate in local 6 (or 0 if none).
                I32Const(0),
                LocalSet(6),
                LocalGet(5),
                I32Const(0xFC00),
                I32And,
                I32Const(0xD800),
                I32Eq,
                If(Empty),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalGet(1),
                I32LtU,
                If(Empty),
                LocalGet(2),
                LocalGet(3),
                I32Const(1),
                I32Add,
                ArrayGetU(u16_ty),
                LocalTee(6),
                I32Const(0xFC00),
                I32And,
                I32Const(0xDC00),
                I32Ne,
                If(Empty),
                I32Const(0),
                LocalSet(6),
                End,
                End,
                End,
                LocalGet(6),
                If(Empty),
                // Valid surrogate pair: cp = 0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                I32Const(0x10000),
                LocalGet(5),
                I32Const(0xD800),
                I32Sub,
                I32Const(10),
                I32Shl,
                I32Add,
                LocalGet(6),
                I32Const(0xDC00),
                I32Sub,
                I32Add,
                LocalSet(5),
                LocalGet(7),
                LocalGet(8),
                I32Const(0xF0),
                LocalGet(5),
                I32Const(18),
                I32ShrU,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(1),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(12),
                I32ShrU,
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(2),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(6),
                I32ShrU,
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(3),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(8),
                I32Const(4),
                I32Add,
                LocalSet(8),
                LocalGet(3),
                I32Const(2),
                I32Add,
                LocalSet(3),
                Else,
                // Lone surrogate -> U+FFFD
                LocalGet(5),
                I32Const(0xF800),
                I32And,
                I32Const(0xD800),
                I32Eq,
                If(Empty),
                I32Const(0xFFFD),
                LocalSet(5),
                End,
                LocalGet(7),
                LocalGet(8),
                I32Const(0xE0),
                LocalGet(5),
                I32Const(12),
                I32ShrU,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(1),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(6),
                I32ShrU,
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(7),
                LocalGet(8),
                I32Const(2),
                I32Add,
                I32Const(0x80),
                LocalGet(5),
                I32Const(0x3F),
                I32And,
                I32Or,
                ArraySet(s_ty),
                LocalGet(8),
                I32Const(3),
                I32Add,
                LocalSet(8),
                LocalGet(3),
                I32Const(1),
                I32Add,
                LocalSet(3),
                End,
                End,
                End,
                Br(0),
                End,
                End,
                LocalGet(7),
                RefAsNonNull,
            ],
        );
        f
    }

    /// Push an `Array[Int]` byte argument to `shiki:crypto.arg`.
    fn crypto_push_bytes(&mut self, bytes_ty: &IrTy) -> u32 {
        const NAME: &str = "crypto.push_bytes";
        if let Some(&f) = self.extra.named.get(NAME) {
            return f;
        }
        let arr_idx = self.table.index(bytes_ty).unwrap();
        let arr_val = self.table.value(bytes_ty).unwrap();
        let host_arg = self.extra.host.crypto_arg.unwrap();
        // params: 0 = arr; locals: 1 = i, 2 = len
        let (f, slot) = self.reserve_helper(vec![arr_val], vec![], vec![(2, I32)]);
        self.extra.named.insert(NAME, f);
        self.fill(
            slot,
            vec![
                LocalGet(0),
                ArrayLen,
                LocalTee(2),
                I32Const(-1),
                LocalGet(2),
                I64ExtendI32U,
                Call(host_arg),
                Drop,
                Block(Empty),
                Loop(Empty),
                LocalGet(1),
                LocalGet(2),
                I32GeU,
                BrIf(1),
                I32Const(0),
                LocalGet(0),
                LocalGet(1),
                self.array_read(arr_idx),
                Call(host_arg),
                LocalGet(1),
                I32Const(1),
                I32Add,
                LocalSet(1),
                Br(0),
                End,
                End,
            ],
        );
        f
    }

    /// Read output bytes from `shiki:crypto.take_byte` into a new `Array[Int]`.
    fn crypto_take_bytes(&mut self, bytes_ty: &IrTy) -> u32 {
        const NAME: &str = "crypto.take_bytes";
        if let Some(&f) = self.extra.named.get(NAME) {
            return f;
        }
        let arr_idx = self.table.index(bytes_ty).unwrap();
        let arr_val = self.table.value(bytes_ty).unwrap();
        let host_take = self.extra.host.crypto_take.unwrap();
        // locals: 0 = arr, 1 = len, 2 = i
        let (f, slot) = self.reserve_helper(
            vec![],
            vec![arr_val],
            vec![
                (
                    1,
                    ValType::Ref(RefType {
                        nullable: true,
                        heap_type: HeapType::Concrete(arr_idx),
                    }),
                ),
                (2, I32),
            ],
        );
        self.extra.named.insert(NAME, f);
        self.fill(
            slot,
            vec![
                I32Const(-1),
                Call(host_take),
                LocalTee(1),
                ArrayNewDefault(arr_idx),
                LocalSet(0),
                Block(Empty),
                Loop(Empty),
                LocalGet(2),
                LocalGet(1),
                I32GeU,
                BrIf(1),
                LocalGet(0),
                LocalGet(2),
                LocalGet(2),
                Call(host_take),
                I64ExtendI32U,
                ArraySet(arr_idx),
                LocalGet(2),
                I32Const(1),
                I32Add,
                LocalSet(2),
                Br(0),
                End,
                End,
                LocalGet(0),
                RefAsNonNull,
            ],
        );
        f
    }

    fn str_ty(&self) -> ValType {
        self.table.value(&IrTy::String).unwrap()
    }

    /// `round` (half away from zero), `min`, `max` (a NaN operand gives
    /// the other one) and `powi` (repeated squaring), as Rust computes them.
    fn float_helper(&mut self, i: N) -> u32 {
        let (params, body): (Vec<ValType>, Vec<Instruction<'static>>) = match i {
            N::F64Round => (
                vec![F64],
                vec![
                    // Half away from zero; the truncation keeps the sign of
                    // zero, and t ± 1 is exact below 2^52.
                    LocalGet(0),
                    F64Trunc,
                    LocalSet(1),
                    LocalGet(0),
                    LocalGet(1),
                    F64Sub,
                    F64Abs,
                    F64Const(Ieee64::from(0.5)),
                    F64Ge,
                    If(BlockType::Result(F64)),
                    LocalGet(1),
                    F64Const(Ieee64::from(1.0)),
                    LocalGet(0),
                    F64Copysign,
                    F64Add,
                    Else,
                    LocalGet(1),
                    End,
                ],
            ),
            // As in basics.rs: a NaN yields the other operand and a tie, such
            // as two signed zeros, the receiver. Raw f64.min/max do neither.
            N::F64Min | N::F64Max => (
                vec![F64, F64],
                vec![
                    LocalGet(1),
                    LocalGet(0),
                    LocalGet(0),
                    LocalGet(0),
                    F64Ne,
                    LocalGet(1),
                    LocalGet(0),
                    if i == N::F64Min { F64Lt } else { F64Gt },
                    I32Or,
                    Select,
                ],
            ),
            _ => (
                vec![F64, I64],
                vec![
                    // basics::powi: invert first, then square and multiply.
                    LocalGet(1),
                    I64Const(0),
                    I64LtS,
                    If(Empty),
                    F64Const(Ieee64::from(1.0)),
                    LocalGet(0),
                    F64Div,
                    LocalSet(0),
                    I64Const(0),
                    LocalGet(1),
                    I64Sub,
                    LocalSet(1),
                    End,
                    F64Const(Ieee64::from(1.0)),
                    LocalSet(2),
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(1),
                    I64Eqz,
                    BrIf(1),
                    LocalGet(1),
                    I64Const(1),
                    I64And,
                    I32WrapI64,
                    If(Empty),
                    LocalGet(2),
                    LocalGet(0),
                    F64Mul,
                    LocalSet(2),
                    End,
                    // Unsigned: |Int.MIN| stays a power of two.
                    LocalGet(1),
                    I64Const(1),
                    I64ShrU,
                    LocalTee(1),
                    I64Eqz,
                    I32Eqz,
                    If(Empty),
                    LocalGet(0),
                    LocalGet(0),
                    F64Mul,
                    LocalSet(0),
                    End,
                    Br(0),
                    End,
                    End,
                    LocalGet(2),
                ],
            ),
        };
        let name = i.name();
        if let Some(&f) = self.extra.named.get(name) {
            return f;
        }
        let locals = match i {
            N::F64Round => vec![(1, F64)],
            N::F64Powi => vec![(1, F64)],
            _ => vec![],
        };
        let (f, slot) = self.reserve_helper(params, vec![F64], locals);
        self.extra.named.insert(name, f);
        self.fill(slot, body);
        f
    }

    // ADR 0342. Storage values use GC packed bytes. A builder reserves
    // four trailing bytes for its published length. A saved prefix that
    // no longer ends there branches into a fresh array.
    fn dense_helper(&mut self, i: N) -> u32 {
        if let Some(&f) = self.extra.named.get(i.name()) {
            return f;
        }
        let (args, result) = i.signature(&IrTy::Unit);
        let t = self.table.index(&IrTy::Octets).unwrap();
        let vt = self.table.value(&IrTy::Octets).unwrap();
        let out = self.table.value(&result).unwrap();
        let params = args.iter().map(|a| self.table.value(a).unwrap()).collect();
        let copy = |dst, src| ArrayCopy {
            array_type_index_dst: dst,
            array_type_index_src: src,
        };
        let mut locals = vec![];
        let body = match i {
            N::DenseFilled => vec![
                LocalGet(1),
                I32WrapI64,
                LocalGet(0),
                I32WrapI64,
                ArrayNew(t),
            ],
            N::DenseNew => vec![
                LocalGet(0),
                I32WrapI64,
                I32Const(4),
                I32Add,
                ArrayNewDefault(t),
            ],
            N::DenseLen => vec![LocalGet(0), ArrayLen, I64ExtendI32U],
            N::DenseAt => vec![
                LocalGet(0),
                LocalGet(1),
                I32WrapI64,
                ArrayGetU(t),
                I64ExtendI32U,
            ],
            N::DenseValidUtf8 => {
                // Locals: 1 = i, 2 = n, 3 = b0, 4 = b1. Strict RFC 3629 UTF-8.
                locals = vec![(4, I32)];
                vec![
                    LocalGet(0),
                    ArrayLen,
                    LocalSet(2),
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(1),
                    LocalGet(2),
                    I32GeU,
                    BrIf(1),
                    LocalGet(0),
                    LocalGet(1),
                    ArrayGetU(t),
                    LocalSet(3),
                    LocalGet(1),
                    I32Const(1),
                    I32Add,
                    LocalSet(1),
                    LocalGet(3),
                    I32Const(128),
                    I32LtU,
                    BrIf(0),
                    LocalGet(3),
                    I32Const(194),
                    I32LtU,
                    LocalGet(3),
                    I32Const(244),
                    I32GtU,
                    I32Or,
                    LocalGet(1),
                    LocalGet(2),
                    I32GeU,
                    I32Or,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(0),
                    LocalGet(1),
                    ArrayGetU(t),
                    LocalSet(4),
                    LocalGet(1),
                    I32Const(1),
                    I32Add,
                    LocalSet(1),
                    LocalGet(4),
                    I32Const(192),
                    I32And,
                    I32Const(128),
                    I32Ne,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(3),
                    I32Const(224),
                    I32LtU,
                    BrIf(0),
                    LocalGet(3),
                    I32Const(224),
                    I32Eq,
                    LocalGet(4),
                    I32Const(160),
                    I32LtU,
                    I32And,
                    LocalGet(3),
                    I32Const(237),
                    I32Eq,
                    LocalGet(4),
                    I32Const(160),
                    I32GeU,
                    I32And,
                    I32Or,
                    LocalGet(3),
                    I32Const(240),
                    I32Eq,
                    LocalGet(4),
                    I32Const(144),
                    I32LtU,
                    I32And,
                    LocalGet(3),
                    I32Const(244),
                    I32Eq,
                    LocalGet(4),
                    I32Const(144),
                    I32GeU,
                    I32And,
                    I32Or,
                    I32Or,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(1),
                    LocalGet(2),
                    I32GeU,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(0),
                    LocalGet(1),
                    ArrayGetU(t),
                    I32Const(192),
                    I32And,
                    I32Const(128),
                    I32Ne,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(1),
                    I32Const(1),
                    I32Add,
                    LocalSet(1),
                    LocalGet(3),
                    I32Const(240),
                    I32LtU,
                    BrIf(0),
                    LocalGet(1),
                    LocalGet(2),
                    I32GeU,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(0),
                    LocalGet(1),
                    ArrayGetU(t),
                    I32Const(192),
                    I32And,
                    I32Const(128),
                    I32Ne,
                    If(Empty),
                    I32Const(0),
                    Return,
                    End,
                    LocalGet(1),
                    I32Const(1),
                    I32Add,
                    LocalSet(1),
                    Br(0),
                    End,
                    End,
                    I32Const(1),
                ]
            }
            N::DenseText | N::DenseUtf8 => {
                let dst = self.table.index(&result).unwrap();
                let src = self.table.index(&args[0]).unwrap();
                locals.push((1, nullable(out)));
                vec![
                    LocalGet(0),
                    ArrayLen,
                    ArrayNewDefault(dst),
                    LocalTee(1),
                    I32Const(0),
                    LocalGet(0),
                    I32Const(0),
                    LocalGet(0),
                    ArrayLen,
                    copy(dst, src),
                    LocalGet(1),
                    RefAsNonNull,
                ]
            }
            N::DenseSlice => {
                locals.push((1, nullable(vt)));
                vec![
                    LocalGet(2),
                    LocalGet(1),
                    I64Sub,
                    I32WrapI64,
                    ArrayNewDefault(t),
                    LocalTee(3),
                    I32Const(0),
                    LocalGet(0),
                    LocalGet(1),
                    I32WrapI64,
                    LocalGet(3),
                    ArrayLen,
                    copy(t, t),
                    LocalGet(3),
                    RefAsNonNull,
                ]
            }
            N::DenseArray => vec![LocalGet(0)],
            N::DensePack => {
                let dst = self.table.index(&result).unwrap();
                let src = self.table.index(&args[0]).unwrap();
                locals = vec![(1, nullable(out)), (1, I32)];
                let mut o = vec![
                    LocalGet(0),
                    ArrayLen,
                    ArrayNewDefault(dst),
                    LocalSet(1),
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(2),
                    LocalGet(0),
                    ArrayLen,
                    I32GeU,
                    BrIf(1),
                    LocalGet(1),
                    LocalGet(2),
                    LocalGet(0),
                    LocalGet(2),
                ];
                o.extend([self.array_read(src), I32WrapI64]);
                o.extend([
                    ArraySet(dst),
                    LocalGet(2),
                    I32Const(1),
                    I32Add,
                    LocalSet(2),
                    Br(0),
                    End,
                    End,
                    LocalGet(1),
                    RefAsNonNull,
                ]);
                o
            }
            N::DensePush | N::DenseExtend => {
                // locals 3 result, 4 used, 5 total, 6 capacity.
                locals = vec![(1, nullable(vt)), (3, I32)];
                let mut o = vec![LocalGet(1), I32WrapI64, LocalTee(4)];
                if i == N::DensePush {
                    o.push(I32Const(1));
                } else {
                    o.extend([LocalGet(2), ArrayLen]);
                }
                o.extend([
                    I32Add,
                    LocalSet(5),
                    LocalGet(0),
                    ArrayLen,
                    I32Const(4),
                    I32Sub,
                    LocalSet(6),
                    I32Const(0),
                ]);
                for j in 0..4 {
                    o.extend([
                        LocalGet(0),
                        LocalGet(6),
                        I32Const(j),
                        I32Add,
                        ArrayGetU(t),
                        I32Const(j * 8),
                        I32Shl,
                        I32Or,
                    ]);
                }
                o.extend([
                    LocalGet(4),
                    I32Ne,
                    LocalGet(5),
                    LocalGet(6),
                    I32GtU,
                    I32Or,
                    If(Empty),
                    LocalGet(5),
                    LocalGet(4),
                    I32Add,
                    I32Const(20),
                    I32Add,
                    ArrayNewDefault(t),
                    LocalTee(3),
                    I32Const(0),
                    LocalGet(0),
                    I32Const(0),
                    LocalGet(4),
                    copy(t, t),
                    Else,
                    LocalGet(0),
                    LocalSet(3),
                    End,
                    LocalGet(3),
                    LocalGet(4),
                    LocalGet(2),
                ]);
                if i == N::DensePush {
                    o.extend([I32WrapI64, ArraySet(t)]);
                } else {
                    o.extend([I32Const(0), LocalGet(2), ArrayLen, copy(t, t)]);
                }
                for j in 0..4 {
                    o.extend([
                        LocalGet(3),
                        LocalGet(3),
                        ArrayLen,
                        I32Const(4 - j),
                        I32Sub,
                        LocalGet(5),
                        I32Const(j * 8),
                        I32ShrU,
                        ArraySet(t),
                    ]);
                }
                o.extend([LocalGet(3), RefAsNonNull]);
                o
            }
            _ => unreachable!(),
        };
        let (f, slot) = self.reserve_helper(params, vec![out], locals);
        self.extra.named.insert(i.name(), f);
        self.fill(slot, body);
        f
    }

    /// `str.from_bytes(Array[Int])` and `str.bytes(s, start, end)`.
    fn string_helper(&mut self, i: N, operand: &IrTy) -> Result<u32, Unsupported> {
        let name = i.name();
        if let Some(&f) = self.extra.named.get(name) {
            return Ok(f);
        }
        let s = self.table.index(&IrTy::String).unwrap();
        let st = self.str_ty();
        let (f, slot) = if i == N::StrFromBytes {
            let a = self.table.index(operand).unwrap();
            let at = self.table.value(operand).unwrap();
            let (f, slot) =
                self.reserve_helper(vec![at], vec![st], vec![(1, nullable(st)), (1, I32)]);
            let body = vec![
                LocalGet(0),
                ArrayLen,
                ArrayNewDefault(s),
                LocalSet(1),
                Block(Empty),
                Loop(Empty),
                LocalGet(2),
                LocalGet(0),
                ArrayLen,
                I32GeU,
                BrIf(1),
                LocalGet(1),
                LocalGet(2),
                LocalGet(0),
                LocalGet(2),
                self.array_read(a),
                I32WrapI64,
                ArraySet(s),
                LocalGet(2),
                I32Const(1),
                I32Add,
                LocalSet(2),
                Br(0),
                End,
                End,
                LocalGet(1),
                RefAsNonNull,
            ];
            self.extra.named.insert(name, f);
            self.fill(slot, body);
            return Ok(f);
        } else {
            self.reserve_helper(vec![st, I64, I64], vec![st], vec![(1, nullable(st))])
        };
        self.extra.named.insert(name, f);
        let body = vec![
            LocalGet(2),
            LocalGet(1),
            I64Sub,
            I32WrapI64,
            ArrayNewDefault(s),
            LocalTee(3),
            I32Const(0),
            LocalGet(0),
            LocalGet(1),
            I32WrapI64,
            LocalGet(2),
            LocalGet(1),
            I64Sub,
            I32WrapI64,
            ArrayCopy {
                array_type_index_dst: s,
                array_type_index_src: s,
            },
            LocalGet(3),
            RefAsNonNull,
        ];
        self.fill(slot, body);
        Ok(f)
    }

    /// Push element `k` (a local) of the array or view in local `v`.
    fn element(&self, t: &IrTy, v: u32, k: u32) -> Vec<Instruction<'static>> {
        let idx = self.table.index(t).unwrap();
        match t {
            IrTy::Octets | IrTy::String => vec![LocalGet(v), LocalGet(k), ArrayGetU(idx)],
            IrTy::StrView => {
                let s = self.table.index(&IrTy::String).unwrap();
                vec![
                    LocalGet(v),
                    read(idx, 0),
                    LocalGet(v),
                    read(idx, 1),
                    LocalGet(k),
                    I32Add,
                    ArrayGetU(s),
                ]
            }
            IrTy::Array(e) => {
                let mut ops = vec![LocalGet(v), LocalGet(k), self.array_read(idx)];
                if self.table.index(e).is_some() {
                    ops.push(RefAsNonNull);
                }
                ops
            }
            IrTy::Slice(e) => {
                let arr = self.table.index(&IrTy::Array(e.clone())).unwrap();
                let mut ops = vec![
                    LocalGet(v),
                    read(idx, 0),
                    LocalGet(v),
                    read(idx, 1),
                    LocalGet(k),
                    I32Add,
                    self.array_read(arr),
                ];
                if self.table.index(e).is_some() {
                    ops.push(RefAsNonNull);
                }
                ops
            }
            _ => unreachable!(),
        }
    }

    fn length(&self, t: &IrTy, v: u32) -> Vec<Instruction<'static>> {
        match t {
            IrTy::Slice(_) | IrTy::StrView => {
                vec![LocalGet(v), read(self.table.index(t).unwrap(), 2)]
            }
            _ => vec![LocalGet(v), ArrayLen],
        }
    }

    /// Compare two values of `t` on the stack with `op`'s helper or inline.
    fn compare_parts(
        &mut self,
        t: &IrTy,
        span: Span,
        eq: bool,
    ) -> Result<Vec<Instruction<'static>>, Unsupported> {
        Ok(match (t, eq) {
            (IrTy::Int, true) => vec![I64Eq],
            (IrTy::Unit | IrTy::Bool | IrTy::Char, true) => vec![I32Eq],
            (IrTy::F32 | IrTy::F64, true) => vec![F64Eq],
            _ => {
                let f = if eq {
                    self.equal(t, span)?
                } else {
                    self.order(t, span)?
                };
                self.nested_call(t, f)
            }
        })
    }

    /// `(T, T) -> i32` structural equality, as the evaluator compares.
    pub(super) fn equal(&mut self, t: &IrTy, span: Span) -> Result<u32, Unsupported> {
        self.structural(t, span, Comparison::Equal)
    }

    /// `(T, T) -> i32` total order in the order of declaration: -1, 0 or 1.
    pub(super) fn order(&mut self, t: &IrTy, span: Span) -> Result<u32, Unsupported> {
        self.structural(t, span, Comparison::Order)
    }

    // Return the node type and helpers for size and zero-based selection.
    // WgBranch has item, count, left, right after the tag and depth.
    // Enum fields follow tag and depth: height, count, key, value, left, right.
    pub(super) fn tree_access(&mut self, id: ir::AdtId, args: &[IrTy]) -> (u32, u32, u32) {
        let ir::Shape::Record(fields) = &self.p.adts[id.0].shape else {
            unreachable!()
        };
        let tree = ir::subst(&fields[0].ty, args);
        let vt = self.table.value(&tree).unwrap();
        let base = self.table.index(&tree).unwrap();
        let node = self.table.variant(&tree, 1).unwrap();
        if let Some(&(size, at)) = self.extra.tree_access.get(&base) {
            return (node, size, at);
        }
        let (size, slot) = self.reserve_helper(vec![vt], vec![I32], vec![]);
        self.fill(
            slot,
            vec![
                LocalGet(0),
                read(base, 0),
                If(BlockType::Result(I32)),
                LocalGet(0),
                cast(node),
                read(node, 3),
                I32WrapI64,
                Else,
                I32Const(0),
                End,
            ],
        );
        let (at, slot) = self.reserve_helper(vec![vt, I32], vec![vt], vec![(1, I32)]);
        let ops = if matches!(self.collection(id), Some(("Deque", _))) {
            vec![
                Loop(Empty),
                LocalGet(1),
                I32Eqz,
                If(Empty),
                LocalGet(0),
                Return,
                End,
                LocalGet(1),
                I32Const(1),
                I32And,
                If(Empty),
                LocalGet(0),
                cast(node),
                read(node, 4),
                LocalSet(0),
                Else,
                LocalGet(0),
                cast(node),
                read(node, 5),
                LocalSet(0),
                End,
                LocalGet(1),
                I32Const(1),
                I32Sub,
                I32Const(1),
                I32ShrU,
                LocalSet(1),
                Br(0),
                End,
                Unreachable,
            ]
        } else {
            vec![
                Loop(Empty),
                LocalGet(0),
                cast(node),
                read(node, 6),
                Call(size),
                LocalTee(2),
                LocalGet(1),
                I32Eq,
                If(Empty),
                LocalGet(0),
                Return,
                End,
                LocalGet(1),
                LocalGet(2),
                I32LtU,
                If(Empty),
                LocalGet(0),
                cast(node),
                read(node, 6),
                LocalSet(0),
                Else,
                LocalGet(1),
                LocalGet(2),
                I32Sub,
                I32Const(1),
                I32Sub,
                LocalSet(1),
                LocalGet(0),
                cast(node),
                read(node, 7),
                LocalSet(0),
                End,
                Br(0),
                End,
                Unreachable,
            ]
        };
        self.fill(slot, ops);
        self.extra.tree_access.insert(base, (size, at));
        (node, size, at)
    }

    fn structural(&mut self, t: &IrTy, span: Span, mode: Comparison) -> Result<u32, Unsupported> {
        let eq = mode == Comparison::Equal;
        let cached = (mode, t.clone());
        if let Some(&f) = self.extra.compares.get(&cached) {
            return Ok(f);
        }
        let vt = self.table.value(t).ok_or(unsupported(span, "value type"))?;
        // locals: 0, 1 operands; 2 index; 3, 4 lengths or tags; 5, 6 parts.
        let (f, slot) = self.reserve_helper(vec![vt, vt], vec![I32], vec![(5, I32)]);
        self.extra.compares.insert(cached, f);
        let mut o = self.recursive_entry(t);
        // `order` of two scalars on the stack via locals 0 and 1.
        let scalar_order = |lt: Instruction<'static>, gt: Instruction<'static>| {
            vec![
                LocalGet(0),
                LocalGet(1),
                lt,
                If(BlockType::Result(I32)),
                I32Const(-1),
                Else,
                LocalGet(0),
                LocalGet(1),
                gt,
                End,
            ]
        };
        match t {
            IrTy::Int | IrTy::Unit | IrTy::Bool | IrTy::Char | IrTy::F32 | IrTy::F64 if eq => {
                o.extend([LocalGet(0), LocalGet(1)]);
                o.extend(self.compare_parts(t, span, true)?);
            }
            IrTy::Int => o.extend(scalar_order(I64LtS, I64GtS)),
            IrTy::Unit | IrTy::Bool | IrTy::Char => o.extend(scalar_order(I32LtU, I32GtU)),
            // The evaluator's `cmp_f64`: NaNs last and equal, then the
            // numeric order with -0 before +0.
            IrTy::F32 | IrTy::F64 => {
                let nan = |x: u32| [LocalGet(x), LocalGet(x), F64Ne];
                let sign = |x: u32| {
                    [
                        LocalGet(x),
                        I64ReinterpretF64,
                        I64Const(63),
                        I64ShrU,
                        I32WrapI64,
                    ]
                };
                o.extend(nan(0));
                o.extend(nan(1));
                o.extend([I32Or, If(BlockType::Result(I32))]);
                o.extend(nan(0));
                o.extend(nan(1));
                o.extend([I32Sub, Else]);
                o.extend([LocalGet(0), LocalGet(1), F64Lt, If(BlockType::Result(I32))]);
                o.extend([I32Const(-1), Else, LocalGet(0), LocalGet(1), F64Gt]);
                o.extend([If(BlockType::Result(I32)), I32Const(1), Else]);
                o.extend(sign(1));
                o.extend(sign(0));
                o.extend([I32Sub, End, End, End]);
            }
            IrTy::Octets | IrTy::String | IrTy::StrView | IrTy::Array(_) | IrTy::Slice(_) => {
                let elem = match t {
                    IrTy::Array(e) | IrTy::Slice(e) => (**e).clone(),
                    _ => IrTy::Char,
                };
                let bytes = matches!(t, IrTy::Octets | IrTy::String | IrTy::StrView);
                o.extend(self.length(t, 0));
                o.push(LocalSet(3));
                o.extend(self.length(t, 1));
                o.push(LocalSet(4));
                if eq {
                    o.extend([
                        LocalGet(3),
                        LocalGet(4),
                        I32Ne,
                        If(Empty),
                        I32Const(0),
                        Return,
                        End,
                    ]);
                }
                o.extend([
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(2),
                    LocalGet(3),
                    I32GeU,
                    BrIf(1),
                    LocalGet(2),
                    LocalGet(4),
                    I32GeU,
                    BrIf(1),
                ]);
                o.extend(self.element(t, 0, 2));
                o.extend(self.element(t, 1, 2));
                if bytes {
                    if eq {
                        o.extend([I32Ne, If(Empty), I32Const(0), Return, End]);
                    } else {
                        o.extend([LocalSet(6), LocalSet(5)]);
                        o.extend([
                            LocalGet(5),
                            LocalGet(6),
                            I32Ne,
                            If(Empty),
                            I32Const(-1),
                            I32Const(1),
                            LocalGet(5),
                            LocalGet(6),
                            I32LtU,
                            Select,
                            Return,
                            End,
                        ]);
                    }
                } else if eq {
                    o.extend(self.compare_parts(&elem, span, true)?);
                    o.extend([I32Eqz, If(Empty), I32Const(0), Return, End]);
                } else {
                    let f = self.structural(&elem, span, mode)?;
                    o.extend(self.nested_call(&elem, f));
                    o.extend([LocalTee(5), If(Empty), LocalGet(5), Return, End]);
                }
                o.extend([
                    LocalGet(2),
                    I32Const(1),
                    I32Add,
                    LocalSet(2),
                    Br(0),
                    End,
                    End,
                ]);
                if eq {
                    o.push(I32Const(1));
                } else {
                    o.extend([
                        LocalGet(3),
                        LocalGet(4),
                        I32LtU,
                        If(BlockType::Result(I32)),
                        I32Const(-1),
                        Else,
                        LocalGet(3),
                        LocalGet(4),
                        I32GtU,
                        End,
                    ]);
                }
            }
            IrTy::Adt(id, args)
                if matches!(
                    self.collection(*id),
                    Some(("Map" | "Set" | "Deque" | "Heap", _))
                ) =>
            {
                let base = self.table.index(t).unwrap();
                let (node, size, at) = self.tree_access(*id, args);
                let deque = matches!(self.collection(*id), Some(("Deque", _)));
                let heap = matches!(self.collection(*id), Some(("Heap", _)));
                for i in 0..2 {
                    o.extend([LocalGet(i), read(base, 1), Call(size), LocalSet(3 + i)]);
                }
                if eq {
                    o.extend([
                        LocalGet(3),
                        LocalGet(4),
                        I32Ne,
                        If(Empty),
                        I32Const(0),
                        Return,
                        End,
                    ]);
                }
                o.extend([
                    Block(Empty),
                    Loop(Empty),
                    LocalGet(2),
                    LocalGet(3),
                    I32GeU,
                    BrIf(1),
                    LocalGet(2),
                    LocalGet(4),
                    I32GeU,
                    BrIf(1),
                ]);
                for (j, part) in args.iter().enumerate() {
                    for i in 0..2 {
                        o.extend([
                            LocalGet(i),
                            read(base, 1),
                            LocalGet(2),
                            Call(at),
                            cast(node),
                            read(
                                node,
                                if deque {
                                    2
                                } else if heap {
                                    5
                                } else {
                                    4 + j
                                },
                            ),
                        ]);
                    }
                    if eq {
                        o.extend(self.compare_parts(part, span, true)?);
                        o.extend([I32Eqz, If(Empty), I32Const(0), Return, End]);
                    } else {
                        let f = self.structural(part, span, mode)?;
                        o.extend(self.nested_call(part, f));
                        o.extend([LocalTee(5), If(Empty), LocalGet(5), Return, End]);
                    }
                }
                o.extend([
                    LocalGet(2),
                    I32Const(1),
                    I32Add,
                    LocalSet(2),
                    Br(0),
                    End,
                    End,
                    LocalGet(3),
                    LocalGet(4),
                ]);
                if eq {
                    o.push(I32Eq);
                } else {
                    o.extend([
                        I32LtU,
                        If(BlockType::Result(I32)),
                        I32Const(-1),
                        Else,
                        LocalGet(3),
                        LocalGet(4),
                        I32GtU,
                        End,
                    ]);
                }
            }
            IrTy::Adt(id, args) => {
                let base = self.table.index(t).unwrap();
                let shape = self.p.adts[id.0].shape.clone();
                match shape {
                    ir::Shape::Record(fs) => {
                        let mut fields: Vec<_> = fs.iter().enumerate().collect();
                        if mode == Comparison::Key
                            && self.p.adts[id.0].item.name != shiki_syntax::TUPLE
                        {
                            fields.sort_by(|a, b| a.1.item.name.cmp(&b.1.item.name));
                        }
                        for (k, fld) in fields {
                            let ft = ir::subst(&fld.ty, args);
                            o.extend([
                                LocalGet(0),
                                read(base, k + 1),
                                LocalGet(1),
                                read(base, k + 1),
                            ]);
                            if eq {
                                o.extend(self.compare_parts(&ft, span, true)?);
                                o.extend([I32Eqz, If(Empty), I32Const(0), Return, End]);
                            } else {
                                let g = self.structural(&ft, span, mode)?;
                                o.extend(self.nested_call(&ft, g));
                                o.extend([LocalTee(5), If(Empty), LocalGet(5), Return, End]);
                            }
                        }
                        o.push(I32Const(i32::from(eq)));
                    }
                    ir::Shape::Enum(vs) => {
                        // Tags first: unequal, or ordered by declaration, or
                        // for keys by name.
                        o.extend([LocalGet(0), read(base, 0), LocalSet(3)]);
                        o.extend([LocalGet(1), read(base, 0), LocalSet(4)]);
                        o.extend([LocalGet(3), LocalGet(4), I32Ne, If(Empty)]);
                        if mode == Comparison::Key {
                            let name = |k: usize| shiki_syntax::variant_name(&vs[k].0.name);
                            let mut names: Vec<usize> = (0..vs.len()).collect();
                            names.sort_by(|a, b| name(*a).cmp(name(*b)));
                            for tag in [3, 4] {
                                o.push(I32Const(0));
                                for (rank, k) in names.iter().enumerate() {
                                    o.extend([
                                        LocalGet(tag),
                                        I32Const(*k as i32),
                                        I32Eq,
                                        I32Const(rank as i32),
                                        I32Mul,
                                        I32Add,
                                    ]);
                                }
                                o.push(LocalSet(tag));
                            }
                        }
                        if eq {
                            o.push(I32Const(0));
                        } else {
                            o.extend([
                                I32Const(-1),
                                I32Const(1),
                                LocalGet(3),
                                LocalGet(4),
                                I32LtU,
                                Select,
                            ]);
                        }
                        o.extend([Return, End]);
                        for (k, (_, fs)) in vs.iter().enumerate() {
                            if fs.is_empty() {
                                continue;
                            }
                            let variant = self.table.variant(t, k).unwrap();
                            o.extend([LocalGet(3), I32Const(k as i32), I32Eq, If(Empty)]);
                            for (j, fld) in fs.iter().enumerate() {
                                let ft = ir::subst(&fld.ty, args);
                                o.extend([
                                    LocalGet(0),
                                    cast(variant),
                                    read(variant, j + 2),
                                    LocalGet(1),
                                    cast(variant),
                                    read(variant, j + 2),
                                ]);
                                if eq {
                                    o.extend(self.compare_parts(&ft, span, true)?);
                                    o.extend([I32Eqz, If(Empty), I32Const(0), Return, End]);
                                } else {
                                    let g = self.structural(&ft, span, mode)?;
                                    o.extend(self.nested_call(&ft, g));
                                    o.extend([LocalTee(5), If(Empty), LocalGet(5), Return, End]);
                                }
                            }
                            o.push(End);
                        }
                        o.push(I32Const(i32::from(eq)));
                    }
                }
            }
            _ => return Err(unsupported(span, "structural comparison")),
        }
        self.fill(slot, o);
        Ok(f)
    }
}
