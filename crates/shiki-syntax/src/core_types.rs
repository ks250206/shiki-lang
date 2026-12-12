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
    ("MeterPerSecond", [0, 1, -1, 0, 0, 0, 0]),
];
impl Dimension {
    pub fn named(s: &str) -> Option<Self> {
        UNITS.iter().find(|(n, _)| *n == s).map(|(_, e)| Self(*e))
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
    Tensor(Dtype, Vec<usize>),
}
impl Numeric {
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
