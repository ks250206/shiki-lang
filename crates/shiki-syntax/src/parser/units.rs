//! Resolve a unit expression once. The checked type keeps only its canonical
//! dimension; input and output conversions carry the affine map to SI.
use super::*;

pub(super) struct Unit {
    pub dim: Dimension,
    pub scale: f64,
    pub offset: f64,
    symbol: String,
}

impl Unit {
    fn named(name: &str) -> Option<Self> {
        let (base, scale, symbol) = match name {
            "Hour" | "h" => ("Second", 3600.0, "h"),
            "Minute" | "min" => ("Second", 60.0, "min"),
            "Day" => ("Second", 86400.0, "d"),
            "Gram" | "g" => ("Kilogram", 1e-3, "g"),
            "Liter" | "Litre" | "L" => ("CubicMeter", 1e-3, "L"),
            "ElectronVolt" | "eV" => ("Joule", 1.602_176_634e-19, "eV"),
            "Angstrom" | "Å" => ("Meter", 1e-10, "Å"),
            "Atmosphere" | "atm" => ("Pascal", 101325.0, "atm"),
            "Bar" | "bar" => ("Pascal", 1e5, "bar"),
            "Celsius" => ("Kelvin", 1.0, "°C"),
            "Fahrenheit" => ("Kelvin", 5.0 / 9.0, "°F"),
            "DeltaCelsius" => ("DeltaKelvin", 1.0, "Δ°C"),
            "DeltaFahrenheit" => ("DeltaKelvin", 5.0 / 9.0, "Δ°F"),
            _ => (
                name,
                1.0,
                match name {
                    "One" => "1",
                    "Kilogram" => "kg",
                    "Meter" => "m",
                    "Second" => "s",
                    "Ampere" => "A",
                    "Kelvin" => "K",
                    "DeltaKelvin" => "ΔK",
                    "Mole" => "mol",
                    "Candela" => "cd",
                    "Hertz" => "Hz",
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
                    _ => name,
                },
            ),
        };
        let offset = match name {
            "Celsius" => 273.15,
            "Fahrenheit" => 273.15 - 32.0 * scale,
            _ => 0.0,
        };
        let mut dim = Dimension::named(base)?;
        // The type remembers a temperature written with a shifted zero (#190).
        dim.origin = match name {
            "Celsius" => Some("Celsius"),
            "Fahrenheit" => Some("Fahrenheit"),
            _ => None,
        };
        Some(Self {
            dim,
            scale,
            offset,
            symbol: symbol.into(),
        })
    }
    fn linear(&self, span: Span) -> Fallible<()> {
        if self.offset != 0.0 {
            return Err(Diagnostic::new(
                "SHK-T010",
                span,
                "use Kelvin or a temperature difference in a compound unit",
            ));
        }
        Ok(())
    }
    fn check_scale(&self, span: Span) -> Fallible<()> {
        if !self.scale.is_finite() || self.scale <= 0.0 {
            return Err(Diagnostic::new(
                "SHK-T010",
                span,
                "unit scale outside F64 range",
            ));
        }
        Ok(())
    }
}

impl Parser<'_> {
    fn unit_factor(&mut self) -> Fallible<Unit> {
        let mut unit = if self.eat("(") {
            let mut u = self.nested(Self::unit)?;
            self.expect(")")?;
            u.symbol = format!("({})", u.symbol);
            u
        } else {
            let name = self.name()?;
            let invalid = || Diagnostic::new("SHK-T010", name.span, "unknown SI unit or prefix");
            if self.eat("[") {
                let (factor, prefix) =
                    si_prefix(&name.text.to_ascii_lowercase()).ok_or_else(invalid)?;
                let mut u = self.nested(Self::unit)?;
                self.expect("]")?;
                u.linear(name.span)?;
                u.scale *= factor;
                u.check_scale(name.span)?;
                u.symbol = if u.symbol.contains(['·', '/', '²', '³', '^']) {
                    format!("{prefix}({})", u.symbol)
                } else {
                    format!("{prefix}{}", u.symbol)
                };
                u
            } else {
                Unit::named(&name.text).ok_or_else(invalid)?
            }
        };
        if self.eat("^") {
            let sign = if self.eat("-") { -1 } else { 1 };
            let span = self.token().span;
            unit.linear(span)?;
            let overflow =
                || Diagnostic::new("SHK-T010", span, "expected a signed 16-bit exponent");
            let n = self
                .text()
                .parse::<i32>()
                .ok()
                .and_then(|n| n.checked_mul(sign))
                .and_then(|n| i16::try_from(n).ok())
                .ok_or_else(overflow)?;
            self.bump();
            unit.dim = unit.dim.pow(n).ok_or_else(overflow)?;
            unit.scale = unit.scale.powi(i32::from(n));
            unit.check_scale(span)?;
            if unit.symbol.contains(['/', '²', '³']) {
                unit.symbol = format!("({})", unit.symbol);
            }
            match n {
                2 => unit.symbol.push('²'),
                3 => unit.symbol.push('³'),
                _ => unit.symbol.push_str(&format!("^{n}")),
            }
        }
        Ok(unit)
    }

    pub(super) fn unit(&mut self) -> Fallible<Unit> {
        let mut u = self.unit_factor()?;
        while matches!(self.text(), "*" | "/") {
            let token = self.bump();
            let op = token.text(self.source);
            let rhs = self.unit_factor()?;
            u.linear(token.span)?;
            rhs.linear(token.span)?;
            u.dim = u.dim.combine(op, rhs.dim).ok_or_else(|| {
                Diagnostic::new("SHK-T010", token.span, "dimension exponent overflow")
            })?;
            if op == "*" {
                u.scale *= rhs.scale;
                if !(rhs.symbol == "h" && u.symbol.ends_with(['A', 'W'])) {
                    u.symbol.push('·');
                }
            } else {
                u.scale /= rhs.scale;
                u.symbol.push('/');
            }
            u.check_scale(token.span)?;
            if op == "/" && rhs.symbol.contains('/') && !rhs.symbol.starts_with('(') {
                u.symbol.push_str(&format!("({})", rhs.symbol));
            } else {
                u.symbol.push_str(&rhs.symbol);
            }
        }
        Ok(u)
    }

    // Keep ordinary record methods such as path.to((destination)) available.
    fn starts_unit(&self) -> bool {
        let mut tokens = self.tokens[self.pos..]
            .iter()
            .filter(|t| t.kind != Kind::Trivia);
        let Some(first) = tokens.find(|t| t.text(self.source) != "(") else {
            return false;
        };
        let name = first.text(self.source);
        let next = tokens.next().map(|t| t.text(self.source));
        !self.locals.iter().any(|v| v == name)
            && match next {
                Some("[") => si_prefix(&name.to_ascii_lowercase()).is_some(),
                Some(")" | "*" | "/" | "^" | ",") => Unit::named(name).is_some(),
                _ => false,
            }
    }

    /// A typed scale witness allows all normal AST walks, module linking and
    /// backend lowering to handle a conversion like any other method call.
    pub(super) fn method_args(&mut self, name: &mut Name) -> Fallible<Vec<Expr>> {
        if !matches!(name.text.as_str(), "to" | "format_unit") || !self.starts_unit() {
            return self.list(")", |p| p.expr(0, true));
        }
        let start = self.token().span.start;
        let unit = self.unit()?;
        let span = self.span(start);
        let lit = |value| Expr {
            kind: ExprKind::Lit(value),
            span,
        };
        let witness = Expr {
            kind: ExprKind::Construct(
                Numeric::Quantity(unit.dim),
                Box::new(lit(Literal::Float(unit.scale))),
                false,
            ),
            span,
        };
        let mut args = vec![witness, lit(Literal::Float(unit.offset))];
        if name.text == "format_unit" {
            self.expect(",")?;
            args.push(lit(Literal::String(unit.symbol.into())));
            args.push(self.expr(0, true)?);
        }
        self.eat(",");
        self.expect(")")?;
        name.text.insert(0, '@');
        Ok(args)
    }
}
