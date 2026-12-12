#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Span {
    pub file: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug)]
pub struct Diagnostic {
    pub code: &'static str,
    pub span: Span,
    pub message: String,
}
impl Diagnostic {
    pub fn new(code: &'static str, span: Span, message: impl Into<String>) -> Self {
        Self {
            code,
            span,
            message: message.into(),
        }
    }
}
pub type Fallible<T> = Result<T, Diagnostic>;

#[derive(Debug, Clone, PartialEq)]
pub enum Literal {
    Unit,
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Char(char),
}

/// SI base dimensions in kg, m, s, A, K, mol, cd order. No implicit scale changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dimension(pub [i16; 7]);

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
        UNITS.iter().find(|(n, _)| *n == s).map(|(_, e)| Self(*e))
    }
    pub fn pow(self, n: i16) -> Option<Self> {
        let mut result = self;
        for e in &mut result.0 {
            *e = e.checked_mul(n)?;
        }
        Some(result)
    }
    pub fn combine(self, op: &str, other: Self) -> Option<Self> {
        let mut v = self.0;
        for (a, b) in v.iter_mut().zip(other.0) {
            *a = match op {
                "*" => a.checked_add(b)?,
                "/" => a.checked_sub(b)?,
                _ => return None,
            };
        }
        Some(Self(v))
    }
}
impl std::fmt::Display for Dimension {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if let Some((name, _)) = UNITS.iter().find(|(_, d)| d == &self.0) {
            return f.write_str(name);
        }
        let mut sep = "";
        for (name, e) in ["kg", "m", "s", "A", "K", "mol", "cd"].iter().zip(self.0) {
            if e != 0 {
                write!(f, "{sep}{name}^{e}")?;
                sep = " ";
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dtype {
    F32,
    F64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Numeric {
    Quantity(Dimension),
    Complex(Option<Dimension>),
    Tensor(Dtype, Vec<usize>),
}
/// SI prefixes on explicit input and output conversions.
pub fn si_factor(name: &str) -> Option<f64> {
    Some(match name {
        "nano" => 1e-9,
        "micro" => 1e-6,
        "milli" => 1e-3,
        "centi" => 1e-2,
        "kilo" => 1e3,
        "mega" => 1e6,
        "giga" => 1e9,
        _ => return None,
    })
}

impl Numeric {
    // None inside Complex denotes bare F64, distinct from Quantity[F64,One].
    pub fn product(&self, op: &str, other: &Self) -> Option<Self> {
        let dim = |s: &Self| match s {
            Self::Quantity(d) | Self::Complex(Some(d)) => *d,
            _ => Dimension([0; 7]),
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
