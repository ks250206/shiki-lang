//! The F64 methods of the loop VM and the numbers it keeps unboxed outside
//! the packed kinds (#1159): fixed-width integers, narrow floats,
//! quantities and complex numbers. Each lives in the word registers, so a
//! loop builds no `Value` until one leaves it.
use super::*;
use shiki_syntax::{Dimension, Dtype, Fixed, Numeric};

/// The F64 methods of [`Op::FloatUn`], computed as `basics::number` does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FloatUnary {
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Log2,
    Log10,
    Signum,
    Cbrt,
    Fract,
    Recip,
    Exp2,
    Ln1p,
    ExpM1,
}

impl FloatUnary {
    pub(super) fn of(name: &str) -> Option<Self> {
        Some(match name {
            "tan" => Self::Tan,
            "asin" => Self::Asin,
            "acos" => Self::Acos,
            "atan" => Self::Atan,
            "sinh" => Self::Sinh,
            "cosh" => Self::Cosh,
            "log2" => Self::Log2,
            "log10" => Self::Log10,
            "signum" => Self::Signum,
            "cbrt" => Self::Cbrt,
            "fract" => Self::Fract,
            "recip" => Self::Recip,
            "exp2" => Self::Exp2,
            "ln_1p" => Self::Ln1p,
            "exp_m1" => Self::ExpM1,
            _ => return None,
        })
    }

    pub(super) fn apply(self, x: f64) -> f64 {
        use crate::fmath;
        match self {
            Self::Tan => fmath::tan(x),
            Self::Asin => fmath::asin(x),
            Self::Acos => fmath::acos(x),
            Self::Atan => fmath::atan(x),
            Self::Sinh => fmath::sinh(x),
            Self::Cosh => fmath::cosh(x),
            Self::Log2 => fmath::log2(x),
            Self::Log10 => fmath::log10(x),
            Self::Signum => x.signum(),
            Self::Cbrt => fmath::cbrt(x),
            Self::Fract => x - x.trunc(),
            Self::Recip => 1.0 / x,
            Self::Exp2 => fmath::exp2(x),
            Self::Ln1p => fmath::log1p(x),
            Self::ExpM1 => fmath::expm1(x),
        }
    }
}

/// `basics::number`'s clamp: bounds out of order or NaN trap.
pub(super) fn clamp(x: f64, low: f64, high: f64, span: Span) -> Fallible<f64> {
    if low.is_nan() || high.is_nan() || low > high {
        return Err(Diagnostic::new("SHK-R007", span, "invalid clamp bounds"));
    }
    Ok(x.clamp(low, high))
}

/// The arithmetic of [`Op::FixedBin`], [`Op::NarrowBin`] and
/// [`Op::ComplexBin`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    WrappingAdd,
    WrappingSub,
    WrappingMul,
    SaturatingAdd,
    SaturatingSub,
    SaturatingMul,
}

impl Arith {
    fn of(op: &str) -> Option<Self> {
        Some(match op {
            "+" => Self::Add,
            "-" => Self::Sub,
            "*" => Self::Mul,
            "/" => Self::Div,
            "%" => Self::Rem,
            "&" => Self::And,
            "|" => Self::Or,
            "^" => Self::Xor,
            "<<" => Self::Shl,
            ">>" => Self::Shr,
            "wrapping_add" => Self::WrappingAdd,
            "wrapping_sub" => Self::WrappingSub,
            "wrapping_mul" => Self::WrappingMul,
            "saturating_add" => Self::SaturatingAdd,
            "saturating_sub" => Self::SaturatingSub,
            "saturating_mul" => Self::SaturatingMul,
            _ => return None,
        })
    }

    fn name(self) -> &'static str {
        match self {
            Self::Add => "+",
            Self::Sub => "-",
            Self::Mul => "*",
            Self::Div => "/",
            Self::Rem => "%",
            Self::And => "&",
            Self::Or => "|",
            Self::Xor => "^",
            Self::Shl => "<<",
            Self::Shr => ">>",
            Self::WrappingAdd => "wrapping_add",
            Self::WrappingSub => "wrapping_sub",
            Self::WrappingMul => "wrapping_mul",
            Self::SaturatingAdd => "saturating_add",
            Self::SaturatingSub => "saturating_sub",
            Self::SaturatingMul => "saturating_mul",
        }
    }
}

/// Whether values of the width fit a word: 128-bit ones stay boxed.
fn one_word(w: Width) -> bool {
    !matches!(w, Width::I128 | Width::U128)
}

/// Whether the word of a value of this width is its value as an `i64`.
fn as_int(w: Width) -> bool {
    one_word(w) && w != Width::U64
}

/// The least and greatest value of a width narrower than a word.
#[inline]
fn limits(w: Width) -> Option<(i64, i64)> {
    Some(match w {
        Width::I8 => (i8::MIN.into(), i8::MAX.into()),
        Width::I16 => (i16::MIN.into(), i16::MAX.into()),
        Width::I32 => (i32::MIN.into(), i32::MAX.into()),
        Width::U8 => (0, u8::MAX.into()),
        Width::U16 => (0, u16::MAX.into()),
        Width::U32 => (0, u32::MAX.into()),
        _ => return None,
    })
}

fn fixed_word(x: Fixed) -> u64 {
    match x {
        Fixed::U64(n) => n,
        x => x.to_int().expect("narrow integer") as u64,
    }
}

fn fixed_of(w: Width, word: u64) -> Fixed {
    match w {
        Width::U64 => Fixed::U64(word),
        w => w.from_int(word as i64).expect("narrow integer"),
    }
}

#[inline]
pub(super) fn fixed_binary(op: Arith, w: Width, x: u64, y: u64, span: Span) -> Fallible<u64> {
    // Words of the narrow widths cannot overflow an i64 here.
    if let Some((low, high)) = limits(w) {
        let (a, b) = (x as i64, y as i64);
        let wide = match op {
            Arith::Add => Some(a + b),
            Arith::Sub => Some(a - b),
            Arith::Mul => a.checked_mul(b),
            Arith::And => return Ok(x & y),
            Arith::Or => return Ok(x | y),
            Arith::Xor => return Ok(x ^ y),
            _ => return fixed_general(op, w, x, y, span),
        };
        return match wide {
            Some(n) if low <= n && n <= high => Ok(n as u64),
            _ => Err(overflow(span)),
        };
    }
    fixed_general(op, w, x, y, span)
}

/// `Value::binary` of two fixed-width integers.
#[inline(never)]
fn fixed_general(op: Arith, w: Width, x: u64, y: u64, span: Span) -> Fallible<u64> {
    if matches!(op, Arith::Div | Arith::Rem) && y == 0 {
        return Err(Diagnostic::new("SHK-R002", span, "division by zero"));
    }
    fixed_of(w, x)
        .binary(op.name(), fixed_of(w, y))
        .map(fixed_word)
        .ok_or_else(|| overflow(span))
}

/// `-x` or `~x` of a fixed-width integer.
pub(super) fn fixed_unary(negate: bool, w: Width, x: u64, span: Span) -> Fallible<u64> {
    let x = fixed_of(w, x);
    Ok(fixed_word(if negate {
        x.checked_neg().ok_or_else(|| overflow(span))?
    } else {
        !x
    }))
}

/// `x.to_i32().unwrap()` and the other checked conversions between integer
/// widths, where `None` is Int.
pub(super) fn convert(from: Option<Width>, to: Option<Width>, x: u64, span: Span) -> Fallible<u64> {
    let n = match from {
        Some(Width::U64) => i128::from(x),
        _ => i128::from(x as i64),
    };
    match to {
        Some(w) => w.from_i128(n).map(fixed_word),
        None => i64::try_from(n).ok().map(|n| n as u64),
    }
    .ok_or_else(|| Diagnostic::new("SHK-R003", span, crate::value::unwrap_failed(&"None")))
}

/// `Value::binary` of two narrow floats: rounded once, NaN canonical.
#[inline]
pub(super) fn narrow_binary(op: Arith, dt: Dtype, x: f64, y: f64) -> u64 {
    let r = match op {
        Arith::Add => x + y,
        Arith::Sub => x - y,
        Arith::Mul => x * y,
        Arith::Div => x / y,
        _ => x % y,
    };
    crate::bulk::canon_nan(dt.round(r)).to_bits()
}

pub(super) fn complex_binary(op: Arith, x: [u64; 2], y: [u64; 2]) -> [u64; 2] {
    let (re, im) = crate::science::complex_arithmetic(op.name(), x.map(f), y.map(f));
    [re.to_bits(), im.to_bits()]
}

/// The register type of an unboxed number outside the packed kinds.
/// Differentiated ones keep their tape in the evaluator, and so do absolute
/// temperatures and units written with an origin, whose values carry more
/// than their dimension.
pub(super) fn number_type(value: &Value) -> Option<Type> {
    match value {
        Value::Lit(Literal::Fixed(n)) => fixed_type(n.width()),
        Value::Lit(Literal::Narrow(dt, _)) => Some(Type::Narrow(*dt)),
        Value::Data(d) if d.nodes.is_none() => numeric_type(&d.spec),
        _ => None,
    }
}

pub(super) fn fixed_type(w: Width) -> Option<Type> {
    one_word(w).then_some(Type::Fixed(w))
}

pub(super) fn numeric_type(spec: &Numeric) -> Option<Type> {
    match spec {
        Numeric::Complex(None) => Some(Type::Complex),
        Numeric::Quantity(unit) => quantity(*unit),
        _ => None,
    }
}

/// The width that a method such as `to_i32` converts to: none for Int.
pub(super) fn conversion(name: &str) -> Option<Option<Width>> {
    match name {
        "to_int" => Some(None),
        name => Width::conversion(name).map(Some),
    }
}

fn quantity(unit: Dimension) -> Option<Type> {
    (!unit.absolute && unit.origin.is_none()).then_some(Type::Quantity(unit))
}

impl Type {
    /// Whether values of the type live unboxed in the word registers.
    pub(super) fn is_word(self) -> bool {
        matches!(self, Scalar(_)) || self.is_number()
    }

    /// Whether the type is an unboxed number outside the packed kinds.
    pub(super) fn is_number(self) -> bool {
        matches!(
            self,
            Type::Fixed(_) | Type::Narrow(_) | Type::Complex | Type::Quantity(_)
        )
    }
}

/// The words of a number of type `ty`; the second one is a complex
/// number's imaginary part. `None` when the value has another type.
pub(super) fn number_words(value: &Value, ty: Type) -> Option<[u64; 2]> {
    if number_type(value) != Some(ty) {
        return None;
    }
    Some(match value {
        Value::Lit(Literal::Fixed(n)) => [fixed_word(**n), 0],
        Value::Lit(Literal::Narrow(_, x)) => [x.to_bits(), 0],
        Value::Data(d) => [
            d.values[0].to_bits(),
            d.values.get(1).map_or(0, |x| x.to_bits()),
        ],
        _ => unreachable!("typed number"),
    })
}

/// Put a number into its registers; whether it has their type.
pub(super) fn load_number(value: &Value, reg: Reg, words: &mut [u64]) -> bool {
    let Some([x, y]) = number_words(value, reg.ty) else {
        return false;
    };
    words[reg.id] = x;
    if reg.ty == Type::Complex {
        words[reg.id + 1] = y;
    }
    true
}

/// The value in the registers of a number.
pub(super) fn number_value(reg: Reg, words: &[u64]) -> Value {
    let x = words[reg.id];
    match reg.ty {
        Type::Fixed(w) => Value::Lit(Literal::Fixed(Box::new(fixed_of(w, x)))),
        Type::Narrow(dt) => Value::Lit(Literal::Narrow(dt, f(x))),
        Type::Quantity(unit) => crate::science::tracked(Numeric::Quantity(unit), vec![f(x)], None),
        Type::Complex => crate::science::tracked(
            Numeric::Complex(None),
            vec![f(x), f(words[reg.id + 1])],
            None,
        ),
        _ => unreachable!("typed number"),
    }
}

impl<'e> Compiler<'e> {
    /// A register that holds the number constant `value`.
    pub(super) fn number_constant(&mut self, value: &Value) -> Option<Reg> {
        let r = self.reg(number_type(value)?);
        let loaded = load_number(value, r, &mut self.frame.words);
        debug_assert!(loaded, "a constant of its own type");
        Some(r)
    }

    /// An integer literal of a fixed width.
    pub(super) fn width_constant(&mut self, value: &Value, w: Width) -> Option<Reg> {
        let Value::Lit(Literal::Int(n)) = value else {
            return None;
        };
        self.number_constant(&Value::Lit(Literal::Fixed(Box::new(w.from_int(*n)?))))
    }

    pub(super) fn copy_number(&mut self, d: Reg, s: Reg) {
        self.emit(Op::Copy(d.id, s.id));
        if d.ty == Type::Complex {
            self.emit(Op::Copy(d.id + 1, s.id + 1));
        }
    }

    /// The word of a number read as an F64: a narrow float, a quantity or a
    /// part of a complex number.
    fn as_float(id: usize) -> Reg {
        Reg {
            ty: Scalar(Float),
            id,
        }
    }

    /// `x op y` where an operand is an unboxed number, as `Value::binary`
    /// computes it. The outer `None` leaves other operands to `binary`.
    pub(super) fn number_binary(
        &mut self,
        op: &str,
        x: Reg,
        y: Reg,
        span: Span,
    ) -> Option<Option<Reg>> {
        if !x.ty.is_number() && !y.ty.is_number() {
            return None;
        }
        Some(self.number_op(op, x, y, span))
    }

    fn number_op(&mut self, op: &str, x: Reg, y: Reg, span: Span) -> Option<Reg> {
        let comparison = crate::value::is_comparison(op);
        let (xf, yf) = (Self::as_float(x.id), Self::as_float(y.id));
        let [xd, yd] = [x.id as u32, y.id as u32];
        match (x.ty, y.ty) {
            (Type::Fixed(w), Type::Fixed(v)) if w == v => {
                if !comparison {
                    let arith = Arith::of(op).filter(|_| !op.starts_with(char::is_alphabetic))?;
                    let d = self.reg(x.ty);
                    self.emit(Op::FixedBin(arith, w, d.id as u32, xd, yd, span));
                    return Some(d);
                }
                if as_int(w) || matches!(op, "==" | "!=") {
                    let int = |r: Reg| Reg {
                        ty: Scalar(Int),
                        id: r.id,
                    };
                    return self.binary(op, int(x), int(y), span);
                }
                let d = self.reg(Scalar(Bool));
                self.emit(match op {
                    "<" => Op::LtU64(d.id, x.id, y.id),
                    "<=" => Op::LeU64(d.id, x.id, y.id),
                    ">" => Op::LtU64(d.id, y.id, x.id),
                    _ => Op::LeU64(d.id, y.id, x.id),
                });
                Some(d)
            }
            (Type::Narrow(a), Type::Narrow(b)) if a == b => {
                if comparison {
                    return self.binary(op, xf, yf, span);
                }
                let arith = Arith::of(op).filter(|a| {
                    matches!(
                        a,
                        Arith::Add | Arith::Sub | Arith::Mul | Arith::Div | Arith::Rem
                    )
                })?;
                let d = self.reg(x.ty);
                self.emit(Op::NarrowBin(arith, a, d.id as u32, xd, yd));
                Some(d)
            }
            (Type::Quantity(a), Type::Quantity(b)) => {
                if comparison {
                    return if a == b {
                        self.binary(op, xf, yf, span)
                    } else {
                        None
                    };
                }
                let ty = quantity(a.combine(op, b)?)?;
                self.typed(op, xf, yf, ty, span)
            }
            // A scale keeps the unit; a dimensionless number divided by a
            // quantity inverts it.
            (Type::Quantity(_), Scalar(Float)) if matches!(op, "*" | "/") => {
                self.typed(op, xf, y, x.ty, span)
            }
            (Scalar(Float), Type::Quantity(_)) if op == "*" => self.typed(op, yf, x, y.ty, span),
            (Scalar(Float), Type::Quantity(b)) if op == "/" => {
                let ty = quantity(Dimension::named("One")?.combine("/", b)?)?;
                self.typed(op, x, yf, ty, span)
            }
            (Type::Complex, Type::Complex) if matches!(op, "==" | "!=") => {
                let re = self.binary("==", xf, yf, span)?;
                let im = self.binary(
                    "==",
                    Self::as_float(x.id + 1),
                    Self::as_float(y.id + 1),
                    span,
                )?;
                let d = self.reg(Scalar(Bool));
                self.emit(Op::BitAnd(d.id, re.id, im.id));
                if op == "!=" {
                    self.emit(Op::NotBool(d.id, d.id));
                }
                Some(d)
            }
            (Type::Complex, Type::Complex) if matches!(op, "+" | "-" | "*" | "/") => {
                let d = self.reg(Type::Complex);
                self.emit(Op::ComplexBin(Arith::of(op)?, d.id as u32, xd, yd));
                Some(d)
            }
            (Type::Complex, Scalar(Float)) if matches!(op, "*" | "/") => {
                let d = self.reg(Type::Complex);
                self.emit(Op::ComplexScale(op == "/", d.id as u32, xd, yd));
                Some(d)
            }
            (Scalar(Float), Type::Complex) if op == "*" => {
                let d = self.reg(Type::Complex);
                self.emit(Op::ComplexScale(false, d.id as u32, yd, xd));
                Some(d)
            }
            _ => self.type_reject(),
        }
    }

    /// F64 arithmetic whose result is a number of type `ty`.
    fn typed(&mut self, op: &str, x: Reg, y: Reg, ty: Type, span: Span) -> Option<Reg> {
        if !matches!(op, "+" | "-" | "*" | "/") {
            return None;
        }
        let r = self.binary(op, x, y, span)?;
        Some(Reg { ty, id: r.id })
    }

    pub(super) fn number_unary(&mut self, op: &str, x: Reg, span: Span) -> Option<Reg> {
        match (x.ty, op) {
            (Type::Fixed(w), "-" | "~") => {
                let d = self.reg(x.ty);
                self.emit(Op::FixedUn(op == "-", w, d.id as u32, x.id as u32, span));
                Some(d)
            }
            (Type::Narrow(_) | Type::Quantity(_), "-") => {
                let d = self.reg(x.ty);
                self.emit(Op::NegF64(d.id, x.id));
                Some(d)
            }
            (Type::Complex, "-") => {
                let d = self.reg(x.ty);
                self.emit(Op::NegF64(d.id, x.id));
                self.emit(Op::NegF64(d.id + 1, x.id + 1));
                Some(d)
            }
            _ => self.type_reject(),
        }
    }

    /// A method of an unboxed number, as `Data::method` and the evaluator's
    /// methods of fixed-width integers and narrow floats compute it.
    pub(super) fn number_method(&mut self, regs: &[Reg], name: &str, span: Span) -> Option<Reg> {
        let part = |ty: Type, id: usize| Reg { ty, id };
        let float = |id: usize| Self::as_float(id);
        match (regs, name) {
            ([x], "to_f64") if let Type::Fixed(w) = x.ty => {
                let d = self.reg(Scalar(Float));
                self.emit(if as_int(w) {
                    Op::IntToF64(d.id, x.id)
                } else {
                    Op::U64ToF64(d.id, x.id)
                });
                Some(d)
            }
            ([x, y], name)
                if let Type::Fixed(w) = x.ty
                    && y.ty == x.ty
                    && let Some(arith) = Arith::of(name) =>
            {
                let d = self.reg(x.ty);
                self.emit(Op::FixedBin(
                    arith,
                    w,
                    d.id as u32,
                    x.id as u32,
                    y.id as u32,
                    span,
                ));
                Some(d)
            }
            ([x], "to_f64") if let Type::Narrow(_) = x.ty => Some(float(x.id)),
            ([x], "is_finite") if matches!(x.ty, Type::Narrow(_) | Type::Quantity(_)) => {
                let d = self.reg(Scalar(Bool));
                self.emit(Op::IsFiniteF64(d.id, x.id));
                Some(d)
            }
            ([x], "is_finite") if x.ty == Type::Complex => {
                let [d, im] = [self.reg(Scalar(Bool)), self.reg(Scalar(Bool))];
                self.emit(Op::IsFiniteF64(d.id, x.id));
                self.emit(Op::IsFiniteF64(im.id, x.id + 1));
                self.emit(Op::BitAnd(d.id, d.id, im.id));
                Some(d)
            }
            ([x], "value") if let Type::Quantity(_) = x.ty => Some(float(x.id)),
            ([x], "abs") if let Type::Quantity(_) = x.ty => {
                let d = self.un_f64(float(x.id), Op::AbsF64)?;
                Some(part(x.ty, d.id))
            }
            ([x], "sqrt") if let Type::Quantity(unit) = x.ty => {
                let ty = quantity(unit.sqrt()?)?;
                let d = self.un_f64(float(x.id), Op::SqrtF64)?;
                Some(part(ty, d.id))
            }
            ([x, y], "min" | "max") if matches!(x.ty, Type::Quantity(_)) && x.ty == y.ty => {
                let d = self.reg(x.ty);
                self.emit(if name == "min" {
                    Op::MinF64(d.id, x.id, y.id)
                } else {
                    Op::MaxF64(d.id, x.id, y.id)
                });
                Some(d)
            }
            ([x], _) if x.ty == Type::Complex => match name {
                "real" => Some(float(x.id)),
                "imag" => Some(float(x.id + 1)),
                "abs" => {
                    let d = self.reg(Scalar(Float));
                    self.emit(Op::HypotF64(d.id, x.id, x.id + 1));
                    Some(d)
                }
                "arg" => {
                    let d = self.reg(Scalar(Float));
                    self.emit(Op::Atan2F64(d.id, x.id + 1, x.id));
                    Some(d)
                }
                "conj" => {
                    let d = self.reg(x.ty);
                    self.emit(Op::Copy(d.id, x.id));
                    self.emit(Op::NegF64(d.id + 1, x.id + 1));
                    Some(d)
                }
                _ => None,
            },
            _ => None,
        }
    }

    /// `Quantity[F64, Unit](x)`.
    pub(super) fn quantity(&mut self, spec: &Numeric, x: &'e Expr) -> Option<Reg> {
        let ty @ Type::Quantity(_) = numeric_type(spec)? else {
            return None;
        };
        let x = self.expr(x)?;
        if x.ty != Scalar(Float) {
            return self.type_reject();
        }
        let d = self.reg(ty);
        self.emit(Op::Copy(d.id, x.id));
        Some(d)
    }

    /// `Complex(re, im)` of two F64s.
    pub(super) fn complex(&mut self, args: &'e [Expr]) -> Option<Reg> {
        let [re, im] = args else { return None };
        let [re, im] = [self.expr(re)?, self.expr(im)?];
        if (re.ty, im.ty) != (Scalar(Float), Scalar(Float)) {
            return self.type_reject();
        }
        let d = self.reg(Type::Complex);
        self.emit(Op::Copy(d.id, re.id));
        self.emit(Op::Copy(d.id + 1, im.id));
        Some(d)
    }

    /// `x.to_int().unwrap()`, `x.to_i32().unwrap()` and the like: trap where
    /// the conversion is `None`.
    pub(super) fn conversion(&mut self, x: Reg, to: Option<Width>, span: Span) -> Option<Reg> {
        let from = match (x.ty, to) {
            (Scalar(Float), None) => {
                let d = self.reg(Scalar(Int));
                self.emit(Op::F64ToInt(d.id, x.id, span));
                return Some(d);
            }
            (Scalar(Int), Some(_)) => None,
            (Type::Fixed(w), _) => Some(w),
            _ => return self.type_reject(),
        };
        let d = self.reg(match to {
            Some(w) => fixed_type(w)?,
            None => Scalar(Int),
        });
        self.emit(Op::Convert(from, to, d.id as u32, x.id as u32, span));
        Some(d)
    }
}
