//! Module-level `const` declarations (ADR 0099). An initializer is a closed
//! expression over literals, operators and other constants. It is evaluated
//! once while parsing, with the same checked arithmetic as the runtime, and
//! every use is replaced by the resulting literal, so no backend, checker or
//! verifier sees a constant at all. An array constant (ADR 0168) is replaced
//! by an array literal of its values; the use is recorded so that every
//! backend builds it once and shares it.
use super::*;
use std::collections::{HashMap, HashSet};

/// A parsed declaration before evaluation.
pub(super) struct Pending {
    pub name: Name,
    pub ty: Type,
    pub value: Expr,
}

/// The longest String a constant initializer may build.
const MAX_STRING: usize = 1 << 20;

/// The most bytes of text the constants of a program may build or copy
/// together: each reference to a String constant, alone or inside an array
/// constant, is a copy.
const MAX_TEXT: usize = 1 << 24;

/// Charges a copy of `value` against [`MAX_ELEMENTS`] and [`MAX_TEXT`].
/// The walk stops as soon as a limit is passed, so a chain of doubling
/// constants fails fast instead of growing.
fn charge_copy(
    value: &Constant,
    span: Span,
    elements: &mut usize,
    text: &mut usize,
) -> Fallible<()> {
    fn walk(value: &Constant, elements: &mut usize, text: &mut usize) -> bool {
        match value {
            Constant::Literal(Literal::String(s)) => {
                *text += s.len();
                *text <= MAX_TEXT
            }
            Constant::Literal(_) => true,
            Constant::Array(items) => {
                *elements += items.len();
                *elements <= MAX_ELEMENTS
                    && items.iter().all(|(_, item)| walk(item, elements, text))
            }
        }
    }
    if walk(value, elements, text) {
        Ok(())
    } else if *elements > MAX_ELEMENTS {
        Err(Diagnostic::new(
            "SHK-C002",
            span,
            "array constants hold at most 65536 elements",
        ))
    } else {
        Err(too_much_text(span))
    }
}

/// Charges the copy of an imported constant that `pub import a.{NAME}`
/// makes (ADR 0167) against the budgets of the package, before the copy.
pub(super) fn charge_reexport(value: &Constant, span: Span) -> Fallible<()> {
    let Spent {
        mut elements,
        mut text,
        ..
    } = spent();
    let charged = charge_copy(value, span, &mut elements, &mut text);
    spend(|s| (s.elements, s.text) = (elements, text));
    charged
}

/// What the constants of the files of one package have spent so far
/// against [`MAX_ELEMENTS`], [`MAX_TEXT`], [`MAX_USE_ELEMENTS`] and
/// [`MAX_USE_TEXT`]
/// (ADR 0168): the files share these budgets, so splitting a program into
/// many modules does not multiply them.
#[derive(Clone, Copy, Default)]
struct Spent {
    elements: usize,
    text: usize,
    use_elements: usize,
    use_text: usize,
}

thread_local! {
    /// The budgets of the package being loaded; `None` outside
    /// [`package_scope`], where each parse starts at zero.
    static PACKAGE: std::cell::Cell<Option<Spent>> = const { std::cell::Cell::new(None) };
}

/// Runs `load`, the loading of one package, with budgets that every file
/// it parses shares. A nested call joins the budgets of the outer one.
pub(crate) fn package_scope<T>(load: impl FnOnce() -> T) -> T {
    struct Leave;
    impl Drop for Leave {
        fn drop(&mut self) {
            PACKAGE.with(|p| p.set(None));
        }
    }
    if PACKAGE.with(|p| p.get()).is_some() {
        return load();
    }
    PACKAGE.with(|p| p.set(Some(Spent::default())));
    let _leave = Leave;
    load()
}

fn spent() -> Spent {
    PACKAGE.with(|p| p.get()).unwrap_or_default()
}

fn spend(update: impl FnOnce(&mut Spent)) {
    PACKAGE.with(|p| {
        if let Some(mut spent) = p.get() {
            update(&mut spent);
            p.set(Some(spent));
        }
    });
}

/// The most elements, counting nested arrays, an array constant may hold.
const MAX_ELEMENTS: usize = 1 << 16;

/// The type a constant can have: a scalar, or an array of them (ADR 0168).
#[derive(Clone, Copy)]
enum ConstType {
    Scalar(&'static str),
    /// The element type and the depth of nesting (1 for `Array[Int]`).
    Array(&'static str, usize),
}

/// The scalar types a constant can have.
fn literal_type(ty: &Type) -> Option<&'static str> {
    match ty {
        Type::Named(name, args) if args.is_empty() => match name.text.as_str() {
            "Int" | "I64" => Some("Int"),
            "Nat" => Some("Nat"),
            "F64" => Some("F64"),
            "Bool" => Some("Bool"),
            "Char" => Some("Char"),
            "String" => Some("String"),
            // `const MASK: U8 = 0x0F` (#216): an Int value of that width.
            other => Width::named(other).map(Width::name),
        },
        _ => None,
    }
}

fn const_type(ty: &Type) -> Option<ConstType> {
    match ty {
        Type::Named(name, args) if name.text == "Array" && args.len() == 1 => {
            match const_type(&args[0])? {
                ConstType::Scalar(element) => Some(ConstType::Array(element, 1)),
                ConstType::Array(element, depth) => Some(ConstType::Array(element, depth + 1)),
            }
        }
        _ => literal_type(ty).map(ConstType::Scalar),
    }
}

fn type_of(value: &Literal) -> &'static str {
    match value {
        Literal::Int(_) => "Int",
        Literal::Float(_) => "F64",
        Literal::Bool(_) => "Bool",
        Literal::Char(_) => "Char",
        Literal::String(_) => "String",
        Literal::Unit => "Unit",
        Literal::Fixed(_) | Literal::Narrow(..) => "a fixed-width number",
    }
}

fn not_constant(span: Span, what: &str) -> Diagnostic {
    Diagnostic::new(
        "SHK-C001",
        span,
        format!(
            "{what} is not a constant expression; a const initializer may only use literals, array literals, arithmetic, bitwise, comparison and boolean operators, if/else, Int.MIN/MAX, F64.PI/E and other consts (compute other values in a fn or a let binding)"
        ),
    )
}

fn too_much_text(span: Span) -> Diagnostic {
    Diagnostic::new(
        "SHK-C002",
        span,
        "the constants of a program hold at most 16 MiB of text, counting each use of a String constant as a copy",
    )
}

fn arithmetic(span: Span, message: &str) -> Diagnostic {
    Diagnostic::new("SHK-C003", span, message)
}

/// A scalar operand: an array constant takes no operators (ADR 0168).
fn scalar(value: Constant, span: Span) -> Fallible<Literal> {
    match value {
        Constant::Literal(l) => Ok(l),
        Constant::Array(_) => Err(Diagnostic::new(
            "SHK-T001",
            span,
            "an operator in a const initializer applies to a scalar, not an array",
        )),
    }
}

struct Evaluator<'a> {
    pending: &'a [Pending],
    index: HashMap<&'a str, usize>,
    values: Vec<Option<Constant>>,
    active: Vec<usize>,
    imported: &'a dyn Fn(&Name) -> Fallible<Option<Constant>>,
    comptime_blocks: &'a HashSet<Span>,
    const_uses: &'a HashSet<Span>,
    /// Array elements built so far, against [`MAX_ELEMENTS`].
    elements: usize,
    /// Bytes of text built or copied so far, against [`MAX_TEXT`].
    text: usize,
}

/// Evaluate every declaration in dependency order. `imported` resolves a
/// qualified `alias::NAME` to the value an imported module exports.
pub(super) fn evaluate(
    pending: &[Pending],
    imported: &dyn Fn(&Name) -> Fallible<Option<Constant>>,
    comptime_blocks: &HashSet<Span>,
    const_uses: &HashSet<Span>,
) -> Fallible<Vec<Constant>> {
    let mut index = HashMap::new();
    for (i, c) in pending.iter().enumerate() {
        if index.insert(c.name.text.as_str(), i).is_some() {
            return Err(Diagnostic::new(
                "SHK-N002",
                c.name.span,
                format!("duplicate const '{}'", c.name.text),
            ));
        }
        if const_type(&c.ty).is_none() {
            return Err(Diagnostic::new(
                "SHK-T001",
                c.ty.span().unwrap_or(c.name.span),
                "a const has type Int, Nat, F64, Bool, Char, String, a fixed-width integer type such as U8, or an Array of them (for other values, declare a function or use a let binding)",
            ));
        }
    }
    let mut evaluator = Evaluator {
        pending,
        index,
        values: vec![None; pending.len()],
        active: vec![],
        imported,
        comptime_blocks,
        const_uses,
        elements: spent().elements,
        text: spent().text,
    };
    let result = pending
        .iter()
        .enumerate()
        .try_for_each(|(i, c)| evaluator.constant(i, c.name.span).map(drop));
    spend(|s| (s.elements, s.text) = (evaluator.elements, evaluator.text));
    result?;
    Ok(evaluator.values.into_iter().map(Option::unwrap).collect())
}

/// Best-effort constant evaluation for syntax recovery / LSP: evaluates each
/// constant independently so a single imported or malformed constant does not
/// hide valid local constants from `comptime` blocks (#414).
pub(super) fn evaluate_best_effort(
    pending: &[Pending],
    comptime_blocks: &HashSet<Span>,
    const_uses: &HashSet<Span>,
) -> HashMap<String, Constant> {
    let mut index = HashMap::new();
    for (i, c) in pending.iter().enumerate() {
        if const_type(&c.ty).is_some() {
            index.entry(c.name.text.as_str()).or_insert(i);
        }
    }
    let no_import = |_: &Name| -> Fallible<Option<Constant>> { Ok(None) };
    let mut evaluator = Evaluator {
        pending,
        index,
        values: vec![None; pending.len()],
        active: vec![],
        imported: &no_import,
        comptime_blocks,
        const_uses,
        elements: 0,
        text: 0,
    };
    for (i, c) in pending.iter().enumerate() {
        if const_type(&c.ty).is_some() {
            let _ = evaluator.constant(i, c.name.span);
            evaluator.active.clear();
        }
    }
    pending
        .iter()
        .zip(evaluator.values)
        .filter_map(|(c, v)| v.map(|val| (c.name.text.clone(), val)))
        .collect()
}

/// The name of a constant type, for messages.
fn type_name(ty: ConstType) -> String {
    match ty {
        ConstType::Scalar(name) => name.to_owned(),
        ConstType::Array(element, depth) => {
            format!("{}{element}{}", "Array[".repeat(depth), "]".repeat(depth))
        }
    }
}

/// Whether `value` is a scalar or holds one at some depth.
fn has_element(value: &Constant) -> bool {
    match value {
        Constant::Literal(_) => true,
        Constant::Array(items) => items.iter().any(|(_, item)| has_element(item)),
    }
}

/// `value` as a constant of `expected`: an unsuffixed Int becomes the
/// declared fixed width, and every element of an array is converted.
fn convert(value: Constant, expected: ConstType, span: Span) -> Fallible<Constant> {
    let (element, depth) = match expected {
        ConstType::Scalar(expected) => {
            let value = scalar(value, span).map_err(|_| {
                Diagnostic::new(
                    "SHK-T001",
                    span,
                    format!("expected {expected}, found an array"),
                )
            })?;
            return convert_scalar(value, expected, span).map(Constant::Literal);
        }
        ConstType::Array(element, depth) => (element, depth),
    };
    let Constant::Array(items) = value else {
        return Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!("expected {}, found a scalar", type_name(expected)),
        ));
    };
    let inner = if depth == 1 {
        ConstType::Scalar(element)
    } else {
        ConstType::Array(element, depth - 1)
    };
    let items = std::sync::Arc::unwrap_or_clone(items)
        .into_iter()
        .map(|(span, item)| Ok((span, convert(item, inner, span)?)))
        .collect::<Fallible<Vec<_>>>()?;
    Ok(Constant::Array(std::sync::Arc::new(items)))
}

fn convert_scalar(value: Literal, expected: &str, span: Span) -> Fallible<Literal> {
    if expected == "Nat" {
        return match value {
            Literal::Int(n) if (0..=i64::from(u32::MAX)).contains(&n) => Ok(Literal::Int(n)),
            Literal::Int(n) => Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!("{n} is out of range for Nat (expected 0..={})", u32::MAX),
            )),
            other => Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!("expected Nat, found {}", type_of(&other)),
            )),
        };
    }
    let value = match (Width::named(expected), value) {
        (Some(width), Literal::Int(n)) => {
            Literal::Fixed(Box::new(width.from_int(n).ok_or_else(|| {
                Diagnostic::new(
                    "SHK-T001",
                    span,
                    format!("{n} is out of range for {expected}"),
                )
            })?))
        }
        (Some(width), Literal::Fixed(f)) if f.width() == width => Literal::Fixed(f),
        (_, value) => value,
    };
    let found = match &value {
        Literal::Fixed(f) => f.width().name(),
        value => type_of(value),
    };
    if expected != found {
        let hint = match (expected, &value) {
            ("F64", Literal::Int(n)) => format!("; write {n}.0"),
            _ => String::new(),
        };
        return Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!("expected {expected}, found {found}{hint}"),
        ));
    }
    Ok(value)
}

impl Evaluator<'_> {
    fn constant(&mut self, i: usize, site: Span) -> Fallible<Constant> {
        if let Some(value) = &self.values[i] {
            return Ok(value.clone());
        }
        if let Some(at) = self.active.iter().position(|&a| a == i) {
            let cycle: Vec<_> = self.active[at..]
                .iter()
                .chain([&i])
                .map(|&a| self.pending[a].name.text.as_str())
                .collect();
            return Err(Diagnostic::new(
                "SHK-C004",
                site,
                format!(
                    "cyclic const initializer: {}; give one of them a literal value",
                    cycle.join(" -> ")
                ),
            ));
        }
        if self.active.len() >= 64 {
            return Err(Diagnostic::new(
                "SHK-C002",
                site,
                "const dependency chain is too deep",
            ));
        }
        self.active.push(i);
        let c = &self.pending[i];
        let value = stacker::maybe_grow(64 * 1024, 1024 * 1024, || self.expr(&c.value, 0))?;
        self.active.pop();
        let expected = const_type(&c.ty).unwrap();
        let value = convert(value, expected, c.value.span)?;
        // A use is an array literal, typed by its elements like any other:
        // with none, the use could not tell its element type.
        if !has_element(&value) {
            return Err(Diagnostic::new(
                "SHK-C001",
                c.value.span,
                format!(
                    "array const '{}' holds no element; an array const needs at least one, so write `[]` where the empty array is used",
                    c.name.text
                ),
            ));
        }
        self.values[i] = Some(value.clone());
        Ok(value)
    }

    /// Charges the elements of a referenced array constant against
    /// [`MAX_ELEMENTS`]: each reference is a copy, so `[A, A]` holds A's
    /// elements twice. The walk stops as soon as the limit is passed, so a
    /// chain of doubling constants fails fast instead of growing.
    /// The text of the copied Strings counts against [`MAX_TEXT`], so a
    /// long String copied into a chain of arrays fails before it is cloned.
    fn charge(&mut self, value: Constant, span: Span) -> Fallible<Constant> {
        charge_copy(&value, span, &mut self.elements, &mut self.text)?;
        Ok(value)
    }

    /// Charges a String built by a literal or by `+` against [`MAX_TEXT`].
    fn charge_text(&mut self, len: usize, span: Span) -> Fallible<()> {
        self.text += len;
        if self.text > MAX_TEXT {
            return Err(too_much_text(span));
        }
        Ok(())
    }

    fn lookup_const(&mut self, n: &Name) -> Fallible<Option<Constant>> {
        if !self.const_uses.contains(&n.span) {
            return Ok(None);
        }
        if n.text.contains("::") {
            return (self.imported)(n);
        }
        if let Some(&i) = self.index.get(n.text.as_str()) {
            return Ok(Some(self.constant(i, n.span)?));
        }
        (self.imported)(n)
    }

    fn expr(&mut self, e: &Expr, depth: usize) -> Fallible<Constant> {
        use ExprKind::*;
        use Literal::*;
        if depth > crate::SYNTAX_HEIGHT_LIMIT {
            return Err(Diagnostic::new(
                "SHK-C002",
                e.span,
                "const initializer is nested too deeply",
            ));
        }
        if matches!(&e.kind, Block(..)) && self.comptime_blocks.contains(&e.span) {
            let folded = crate::comptime::evaluate_with_consts(e, &mut |n| self.lookup_const(n))?;
            let folded_expr = Expr {
                kind: folded,
                span: e.span,
            };
            return self.expr(&folded_expr, depth + 1);
        }
        let literal = match &e.kind {
            Lit(String(x)) => {
                self.charge_text(x.len(), e.span)?;
                String(x.clone())
            }
            Lit(l @ (Int(_) | Float(_) | Bool(_) | Char(_) | Fixed(_))) => l.clone(),
            Lit(_) => return Err(not_constant(e.span, "this literal")),
            // `[2, 3, 5]` and `[[1], [2, 3]]` (ADR 0168).
            Array(items) => {
                self.elements += items.len();
                if self.elements > MAX_ELEMENTS {
                    return Err(Diagnostic::new(
                        "SHK-C002",
                        e.span,
                        "array constants hold at most 65536 elements",
                    ));
                }
                let items = items
                    .iter()
                    .map(|item| Ok((item.span, self.expr(item, depth + 1)?)))
                    .collect::<Fallible<Vec<_>>>()?;
                return Ok(Constant::Array(std::sync::Arc::new(items)));
            }
            // The built-in constants of the scalar types.
            Var(n) if matches!(n.text.as_str(), "Int.MAX" | "I64.MAX") => Int(i64::MAX),
            Var(n) if matches!(n.text.as_str(), "Int.MIN" | "I64.MIN") => Int(i64::MIN),
            Var(n) if n.text == "F64.PI" => Float(std::f64::consts::PI),
            Var(n) if n.text == "F64.E" => Float(std::f64::consts::E),
            Var(n) if let Some(Float(x)) = crate::float_limit(&n.text) => Float(x),
            Var(n) if n.text.contains("::") => {
                return match (self.imported)(n)? {
                    Some(value) => self.charge(value, e.span),
                    None => Err(not_constant(n.span, &format!("'{}'", n.text))),
                };
            }
            Var(n) => {
                return match self.index.get(n.text.as_str()) {
                    Some(&i) => {
                        let value = self.constant(i, n.span)?;
                        self.charge(value, e.span)
                    }
                    None => Err(not_constant(n.span, &format!("'{}'", n.text))),
                };
            }
            Block(stmts, Some(tail)) if stmts.is_empty() => return self.expr(tail, depth + 1),
            If(cond, yes, Some(no)) => {
                return match scalar(self.expr(cond, depth + 1)?, cond.span)? {
                    Bool(true) => self.expr(yes, depth + 1),
                    Bool(false) => self.expr(no, depth + 1),
                    other => Err(mismatch(cond.span, "Bool", &other)),
                };
            }
            Unary(op, arg) => {
                let value = scalar(self.expr(arg, depth + 1)?, arg.span)?;
                match (op.as_str(), value) {
                    ("-", Int(n)) => Int(n
                        .checked_neg()
                        .ok_or_else(|| arithmetic(e.span, "const Int overflow"))?),
                    ("-", Float(x)) => Float(-x),
                    ("!", Bool(b)) => Bool(!b),
                    ("~", Int(n)) => Int(!n),
                    (_, other) => {
                        return Err(Diagnostic::new(
                            "SHK-T001",
                            e.span,
                            format!("operator '{op}' cannot be applied to {}", type_of(&other)),
                        ));
                    }
                }
            }
            Binary(op, left, right) => {
                let a = scalar(self.expr(left, depth + 1)?, left.span)?;
                if matches!((op.as_str(), &a), ("&&", Bool(false)) | ("||", Bool(true))) {
                    return Ok(Constant::Literal(a));
                }
                let b = scalar(self.expr(right, depth + 1)?, right.span)?;
                let result = binary(op, a, b, e.span)?;
                if let String(x) = &result {
                    self.charge_text(x.len(), e.span)?;
                }
                result
            }
            Call(..) | Method(..) | Apply(..) => return Err(not_constant(e.span, "a call")),
            _ => return Err(not_constant(e.span, "this expression")),
        };
        Ok(Constant::Literal(literal))
    }
}

fn mismatch(span: Span, expected: &str, found: &Literal) -> Diagnostic {
    Diagnostic::new(
        "SHK-T001",
        span,
        format!("expected {expected}, found {}", type_of(found)),
    )
}

fn binary(op: &str, a: Literal, b: Literal, span: Span) -> Fallible<Literal> {
    use Literal::*;
    if type_of(&a) != type_of(&b) {
        return Err(Diagnostic::new(
            "SHK-T001",
            span,
            format!(
                "operator '{op}' needs operands of one type, found {} and {}",
                type_of(&a),
                type_of(&b)
            ),
        ));
    }
    let invalid = |a: &Literal| {
        Diagnostic::new(
            "SHK-T001",
            span,
            format!("operator '{op}' cannot be applied to {}", type_of(a)),
        )
    };
    let overflow = || arithmetic(span, "const Int overflow or invalid shift");
    Ok(match op {
        "==" => Bool(a == b),
        "!=" => Bool(a != b),
        "<" | "<=" | ">" | ">=" => {
            let order = match (&a, &b) {
                (Int(x), Int(y)) => x.partial_cmp(y),
                (Float(x), Float(y)) => x.partial_cmp(y),
                (Char(x), Char(y)) => x.partial_cmp(y),
                (String(x), String(y)) => x.partial_cmp(y),
                _ => return Err(invalid(&a)),
            };
            Bool(order.is_some_and(|o| match op {
                "<" => o.is_lt(),
                "<=" => o.is_le(),
                ">" => o.is_gt(),
                _ => o.is_ge(),
            }))
        }
        "&&" | "||" => match b {
            Bool(_) => b,
            _ => return Err(invalid(&b)),
        },
        _ => match (a, b) {
            (String(mut x), String(y)) if op == "+" => {
                // Repeated `A + A` doubles; keep the result source-sized.
                if x.len() + y.len() > MAX_STRING {
                    return Err(Diagnostic::new(
                        "SHK-C002",
                        span,
                        "const String exceeds 1 MiB",
                    ));
                }
                x.push_str(&y);
                String(x)
            }
            (Int(_), Int(0)) if matches!(op, "/" | "%") => {
                return Err(arithmetic(span, "const division by zero"));
            }
            (Int(_), Int(..0)) if op == "**" => {
                return Err(arithmetic(span, "negative integer exponent"));
            }
            (Int(x), Int(y)) => Int(match op {
                "+" => x.checked_add(y),
                "-" => x.checked_sub(y),
                "*" => x.checked_mul(y),
                "**" => checked_int_pow(x, y),
                "/" => x.checked_div(y),
                "%" => x.checked_rem(y),
                "&" => Some(x & y),
                "|" => Some(x | y),
                "^" => Some(x ^ y),
                "<<" => u32::try_from(y).ok().and_then(|n| x.checked_shl(n)),
                ">>" => u32::try_from(y).ok().and_then(|n| x.checked_shr(n)),
                _ => return Err(invalid(&Int(x))),
            }
            .ok_or_else(overflow)?),
            (Float(x), Float(y)) => {
                let value = match op {
                    "+" => x + y,
                    "-" => x - y,
                    "*" => x * y,
                    "/" => x / y,
                    "%" => x % y,
                    "**" => x.powf(y),
                    _ => return Err(invalid(&Float(x))),
                };
                if !value.is_finite() {
                    return Err(arithmetic(span, "const F64 result is not finite"));
                }
                Float(value)
            }
            (a, _) => return Err(invalid(&a)),
        },
    })
}

/// Replace every recorded use: `Var` in expressions and the unit-variant
/// spelling in patterns. `value` returns the constant of a use; one that
/// failed to resolve was already reported.
///
/// Every use of an array constant becomes an array literal at the span of
/// the use (ADR 0168). Its elements get fresh synthetic spans, so that
/// each use types its elements on its own (an unsuffixed `Int` element
/// may adopt a fixed width at one use and not at another, as the literal
/// of a scalar constant does); `origins` maps them back to the use.
pub(super) struct Uses<'a> {
    pub spans: &'a HashSet<Span>,
    pub comptime_blocks: &'a HashSet<Span>,
    pub value: &'a dyn Fn(&Name) -> Fallible<Constant>,
    pub try_value: &'a dyn Fn(&Name) -> Fallible<Option<Constant>>,
    /// The spans of the array literals that replaced uses.
    pub arrays: std::cell::RefCell<Vec<Span>>,
    /// The next synthetic offset of this file.
    pub next: std::cell::Cell<usize>,
    /// Synthetic span ranges and the use each stands for (Program::synthetic).
    pub origins: std::cell::RefCell<Vec<(Span, Span)>>,
    /// Elements and bytes of text the replaced uses copied so far, against
    /// [`MAX_USE_ELEMENTS`] and [`MAX_USE_TEXT`].
    pub copied: std::cell::Cell<(usize, usize)>,
    /// `comptime { ... }` blocks deferred to post-check compile-time evaluation (#450).
    pub deferred_comptime: std::cell::RefCell<Vec<Span>>,
}

/// The most array elements the uses of constants in a program may copy
/// together, across the files of its package: each use becomes its own
/// array literal (ADR 0168).
const MAX_USE_ELEMENTS: usize = 1 << 19;

/// The most bytes of text the uses of String constants in a program may
/// copy together.
const MAX_USE_TEXT: usize = 1 << 26;

/// Charges a use of `value` against the copies of its program before the
/// use is built, so that naming a large constant many times fails fast.
fn charge_use(value: &Constant, span: Span, uses: &Uses<'_>) -> Fallible<()> {
    fn walk(value: &Constant, elements: &mut usize, text: &mut usize) -> bool {
        match value {
            Constant::Literal(Literal::String(s)) => {
                *text += s.len();
                *text <= MAX_USE_TEXT
            }
            Constant::Literal(_) => true,
            Constant::Array(items) => {
                *elements += items.len();
                *elements <= MAX_USE_ELEMENTS
                    && items.iter().all(|(_, item)| walk(item, elements, text))
            }
        }
    }
    let (mut elements, mut text) = uses.copied.get();
    let ok = walk(value, &mut elements, &mut text);
    uses.copied.set((elements, text));
    if ok {
        return Ok(());
    }
    Err(Diagnostic::new(
        "SHK-C002",
        span,
        if elements > MAX_USE_ELEMENTS {
            "the uses of array constants in a program copy at most 524288 elements together; each use is a copy, so bind a large constant to a local once and use the local"
        } else {
            "the uses of String constants in a program copy at most 64 MiB of text together; each use is a copy, so bind a large constant to a local once and use the local"
        },
    ))
}

/// Where the uses of a file start: what the files before it copied.
pub(super) fn copied_before() -> (usize, usize) {
    let s = spent();
    (s.use_elements, s.use_text)
}

/// Records what the uses of a file copied, for the files after it.
pub(super) fn copied_after(copied: (usize, usize)) {
    spend(|s| (s.use_elements, s.use_text) = copied);
}

pub(super) fn substitute(expr: &mut Expr, uses: &Uses<'_>) -> Fallible<()> {
    stacker::maybe_grow(64 * 1024, 1024 * 1024, || visit(expr, uses))
}

/// The expression of a constant value at `span`: a literal, or an array
/// literal whose elements take spans from `fresh`.
fn constant_expr(value: &Constant, span: Span, fresh: &mut dyn FnMut() -> Span) -> Expr {
    let kind = match value {
        Constant::Literal(l) => ExprKind::Lit(l.clone()),
        Constant::Array(items) => ExprKind::Array(
            items
                .iter()
                .map(|(_, item)| {
                    let span = fresh();
                    constant_expr(item, span, fresh)
                })
                .collect(),
        ),
    };
    Expr { span, kind }
}

/// The expression that replaces a use of a constant at `span`.
fn use_expr(value: &Constant, span: Span, uses: &Uses<'_>) -> Expr {
    let Constant::Array(_) = value else {
        return constant_expr(value, span, &mut || span);
    };
    uses.arrays.borrow_mut().push(span);
    let first = uses.next.get();
    let mut next = first;
    let expr = constant_expr(value, span, &mut || {
        let start = next;
        next += 1;
        Span {
            file: span.file,
            start,
            end: start,
        }
    });
    uses.next.set(next);
    uses.origins.borrow_mut().push((
        Span {
            file: span.file,
            start: first,
            end: next,
        },
        span,
    ));
    expr
}

fn visit(e: &mut Expr, uses: &Uses<'_>) -> Fallible<()> {
    use ExprKind::*;
    if matches!(&e.kind, Block(..)) && uses.comptime_blocks.contains(&e.span) {
        match crate::comptime::evaluate_with_consts(e, &mut |n| (uses.try_value)(n)) {
            Ok(folded) => {
                e.kind = folded;
                return Ok(());
            }
            Err(d) if d.code == "SHK-C001" => {
                uses.deferred_comptime.borrow_mut().push(e.span);
            }
            Err(d) => return Err(d),
        }
    }
    let go = |e: &mut Expr| substitute(e, uses);
    match &mut e.kind {
        Var(n) if uses.spans.contains(&n.span) => {
            let value = (uses.value)(n)?;
            charge_use(&value, e.span, uses)?;
            *e = use_expr(&value, e.span, uses);
        }
        Var(_) | Lit(_) | Continue(_) | Break(_, None) | Return(None) => {}
        Break(_, Some(x))
        | Return(Some(x))
        | Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Quantifier(_, _, _, x) => go(x)?,
        Call(_, args) | Array(args) => {
            for a in args {
                go(a)?;
            }
        }
        Method(x, _, args) | Apply(x, args) => {
            go(x)?;
            for a in args {
                go(a)?;
            }
        }
        Closure(c) => {
            let c = std::sync::Arc::get_mut(c).expect("fresh syntax");
            go(&mut c.body)?;
        }
        Struct(_, fields) | Validated(_, fields) | DefaultStruct(_, fields) => {
            for (_, v) in fields {
                go(v)?;
            }
        }
        Update(_, fields, base) => {
            for (_, v) in fields {
                go(v)?;
            }
            go(base)?;
        }
        Index(a, b) | Binary(_, a, b) => {
            go(a)?;
            go(b)?;
        }
        If(c, y, n) => {
            go(c)?;
            go(y)?;
            if let Some(n) = n {
                go(n)?;
            }
        }
        While(c, spec, body) => {
            go(c)?;
            spec_exprs(spec, &go)?;
            go(body)?;
        }
        For(p, items, spec, body) => {
            pattern(p, uses)?;
            go(items)?;
            spec_exprs(spec, &go)?;
            go(body)?;
        }
        Match(v, arms) => {
            go(v)?;
            for arm in arms {
                pattern(&mut arm.pattern, uses)?;
                if let Some(g) = &mut arm.guard {
                    go(g)?;
                }
                go(&mut arm.body)?;
            }
        }
        Block(stmts, tail) => {
            for stmt in stmts {
                match stmt {
                    Statement::Bind(p, _, v) => {
                        pattern(p, uses)?;
                        go(v)?;
                    }
                    Statement::Let { value: v, .. }
                    | Statement::Assert(v)
                    | Statement::Discard(v) => go(v)?,
                    Statement::Assign(_, path, _, v) => {
                        for step in path {
                            if let Place::Index(i) = step {
                                go(i)?;
                            }
                        }
                        go(v)?;
                    }
                }
            }
            if let Some(t) = tail {
                go(t)?;
            }
        }
    }
    Ok(())
}

fn spec_exprs(spec: &mut LoopSpec, go: &dyn Fn(&mut Expr) -> Fallible<()>) -> Fallible<()> {
    for e in spec.invariants.iter_mut().chain(&mut spec.decreases) {
        go(e)?;
    }
    Ok(())
}

fn pattern(p: &mut Pattern, uses: &Uses<'_>) -> Fallible<()> {
    match &mut p.kind {
        PatKind::Variant(n, args) if args.is_empty() && uses.spans.contains(&n.span) => {
            let value = (uses.value)(n)?;
            charge_use(&value, n.span, uses)?;
            let literal = match value {
                Constant::Literal(l) => l,
                Constant::Array(_) => {
                    return Err(Diagnostic::new(
                        "SHK-P001",
                        n.span,
                        format!(
                            "array const '{}' cannot be a pattern; compare in a guard: `xs if xs == {}`",
                            n.text, n.text
                        ),
                    ));
                }
            };
            if matches!(literal, Literal::Float(_)) {
                return Err(Diagnostic::new(
                    "SHK-P001",
                    n.span,
                    format!(
                        "F64 const '{}' cannot be a pattern; float patterns are unsupported, so compare in a guard: `x if x == {}`",
                        n.text, n.text
                    ),
                ));
            }
            p.kind = PatKind::Lit(literal);
        }
        _ => {
            for a in p.children_mut() {
                pattern(a, uses)?;
            }
        }
    }
    Ok(())
}
