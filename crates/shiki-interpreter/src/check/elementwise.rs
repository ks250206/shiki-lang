//! Elementwise operators on arrays, vectors and matrices (ADR 0107).
//! `+ - * /` and the orderings `< <= > >=` apply element by element, and a
//! scalar operand is broadcast. `==` and `!=` keep comparing whole values.
//! Each element pair follows the scalar rules, so quantities keep their
//! dimensional checks. Vectors and matrices only meet values of the same
//! shape; a dynamic `Array` checks lengths at run time (`SHK-R007`).
use super::*;

/// Operators that apply element by element.
pub(super) fn lifted(op: &str) -> bool {
    matches!(op, "+" | "-" | "*" | "/" | "<" | "<=" | ">" | ">=")
}

/// An array, vector or matrix: a value an elementwise operator maps over.
pub(crate) fn container(t: &Ty) -> bool {
    matches!(t, Ty::Array(_) | Ty::Sized(..))
}

/// Element types of an elementwise operator: the built-in numbers.
pub(crate) fn scalar(t: &Ty) -> bool {
    t.numeric() || matches!(t, Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_)))
}

/// The innermost element of nested containers.
pub(crate) fn leaf(t: &Ty) -> &Ty {
    match t {
        Ty::Array(t) | Ty::Sized(t, _) => leaf(t),
        _ => t,
    }
}

fn mismatch(op: &str, x: &Ty, y: &Ty, span: Span) -> Diagnostic {
    let code = if matches!(x, Ty::Numeric(_)) || matches!(y, Ty::Numeric(_)) {
        "SHK-T010"
    } else {
        "SHK-T001"
    };
    Diagnostic::new(
        code,
        span,
        format!("operator '{op}' is not defined for elements {x} and {y}"),
    )
}

/// The result of `x op y` for two scalar elements, by the scalar rules.
pub(crate) fn element(op: &str, x: &Ty, y: &Ty, span: Span) -> Fallible<Ty> {
    use Numeric::{Complex, Quantity};
    if !scalar(x) || !scalar(y) {
        return Err(mismatch(op, x, y, span));
    }
    match op {
        "+" | "-" => match (x, y) {
            (Ty::Numeric(Quantity(a)), Ty::Numeric(Quantity(b))) => {
                let dim = a.combine(op, *b).ok_or_else(|| {
                    Diagnostic::new(
                        "SHK-T010",
                        span,
                        format!("incompatible quantities: {a} {op} {b}"),
                    )
                })?;
                Ok(Ty::Numeric(Quantity(dim)))
            }
            _ if x == y => Ok(x.clone()),
            _ => Err(mismatch(op, x, y, span)),
        },
        "*" | "/" => match (x, y) {
            (Ty::Numeric(a), Ty::Numeric(b)) => a
                .product(op, b)
                .map(Ty::Numeric)
                .ok_or_else(|| Diagnostic::new("SHK-T010", span, "dimension exponent overflow")),
            (Ty::Numeric(Quantity(_) | Complex(_)), Ty::F64) => Ok(x.clone()),
            (Ty::F64, Ty::Numeric(Quantity(_) | Complex(_))) if op == "*" => Ok(y.clone()),
            _ if x == y => Ok(x.clone()),
            _ => Err(mismatch(op, x, y, span)),
        },
        _ if x == y && x.numeric() => Ok(Ty::Bool),
        _ => Err(mismatch(op, x, y, span)),
    }
}

impl Checker<'_> {
    /// The type of `a op b` when either operand is an array, a vector or a
    /// matrix: the same container of the element results.
    pub(super) fn lift(&mut self, op: &str, a: &Ty, b: &Ty, span: Span) -> Fallible<Ty> {
        let a = self.inf.resolve(a);
        let b = self.inf.resolve(b);
        match (&a, &b) {
            (Ty::Array(x), Ty::Array(y)) => Ok(Ty::Array(Box::new(self.lift(op, x, y, span)?))),
            (Ty::Sized(x, xs), Ty::Sized(y, ys)) => {
                let same = xs.len() == ys.len()
                    && !xs
                        .iter()
                        .zip(ys)
                        .any(|(m, n)| matches!((m, n), (Ty::Nat(m), Ty::Nat(n)) if m != n));
                if !same {
                    return Err(Diagnostic::new(
                        "SHK-T009",
                        span,
                        format!("operator '{op}' needs operands of the same shape: {a} and {b}"),
                    ));
                }
                for (m, n) in xs.iter().zip(ys) {
                    self.inf.unify(m, n, span).map_err(|_| {
                        Diagnostic::new(
                            "SHK-T009",
                            span,
                            format!(
                                "operator '{op}' needs operands of the same shape: {a} and {b}"
                            ),
                        )
                    })?;
                }
                let item = self.lift(op, x, y, span)?;
                let dims = xs.iter().map(|d| self.inf.resolve(d)).collect();
                Ok(Ty::Sized(Box::new(item), dims))
            }
            (Ty::Array(_), Ty::Sized(..)) | (Ty::Sized(..), Ty::Array(_)) => Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!(
                    "operator '{op}' mixes {a} and {b}; convert the vector or matrix with to_array()"
                ),
            )),
            (Ty::Array(x), _) => Ok(Ty::Array(Box::new(self.lift(op, x, &b, span)?))),
            (_, Ty::Array(y)) => Ok(Ty::Array(Box::new(self.lift(op, &a, y, span)?))),
            (Ty::Sized(x, dims), _) => Ok(Ty::Sized(
                Box::new(self.lift(op, x, &b, span)?),
                dims.clone(),
            )),
            (_, Ty::Sized(y, dims)) => Ok(Ty::Sized(
                Box::new(self.lift(op, &a, y, span)?),
                dims.clone(),
            )),
            (Ty::Var(_), _) | (_, Ty::Var(_)) => Err(Diagnostic::new(
                "SHK-T001",
                span,
                format!("operator '{op}' needs known element types, found {a} and {b}"),
            )),
            _ => element(op, &a, &b, span),
        }
    }
}

impl Checker<'_> {
    /// An array literal where a vector or a matrix is expected: one item
    /// per element or row, counted at compile time (ADR 0107).
    pub(super) fn sized_literal(
        &mut self,
        items: &[Expr],
        item: &Ty,
        dims: &[Ty],
        span: Span,
    ) -> Fallible<Ty> {
        let expected = Ty::Sized(Box::new(item.clone()), dims.to_vec());
        match self.inf.resolve(&dims[0]) {
            Ty::Nat(n) if n == items.len() => {}
            Ty::Nat(n) => {
                return Err(Diagnostic::new(
                    "SHK-T009",
                    span,
                    format!("expected {n} items for {expected}, found {}", items.len()),
                ));
            }
            Ty::Var(_) => self.inf.unify(&dims[0], &Ty::Nat(items.len()), span)?,
            _ => {
                return Err(Diagnostic::new(
                    "SHK-T009",
                    span,
                    format!(
                        "an array literal has a known length, but {expected} has a symbolic one"
                    ),
                ));
            }
        }
        let element = super::sized_item(item.clone(), dims.to_vec());
        let mut diverges = false;
        for x in items {
            diverges |= self.expect(x, &element)? == Ty::Never;
        }
        Ok(if diverges {
            Ty::Never
        } else {
            self.inf.resolve(&expected)
        })
    }

    /// Methods of `Vector[T, N]` and `Matrix[T, M, N]` (ADR 0107).
    pub(super) fn sized_method(
        &mut self,
        ty: &Ty,
        item: &Ty,
        dims: &[Ty],
        name: &Name,
        args: &[Expr],
    ) -> Fallible<Ty> {
        let sized = |item: Ty, dims: Vec<Ty>| Ty::Sized(Box::new(item), dims);
        let row = super::sized_item(item.clone(), dims.to_vec());
        let vector = dims.len() == 1;
        let (params, result) = match name.text.as_str() {
            "len" if vector => (vec![], Ty::Int),
            "rows" | "cols" if !vector => (vec![], Ty::Int),
            "get" => (vec![Ty::Int], Ty::Option(Box::new(row))),
            "iter" => (vec![], Ty::Iterator(Box::new(row))),
            "to_array" if vector => (vec![], Ty::Array(Box::new(item.clone()))),
            "to_array" => (
                vec![],
                Ty::Array(Box::new(Ty::Array(Box::new(item.clone())))),
            ),
            "sum" if vector => (vec![], self.sum_of(item, name.span)?),
            "norm" if vector && matches!(item, Ty::F64 | Ty::Numeric(Numeric::Quantity(_))) => {
                if let Ty::Numeric(Numeric::Quantity(dim)) = item {
                    if dim.absolute {
                        return Err(Diagnostic::new(
                            "SHK-T010",
                            name.span,
                            format!("cannot take norm of affine quantity {item}"),
                        ));
                    }
                    let squared = element("*", item, item, name.span)?;
                    let _ = self.sum_of(&squared, name.span)?;
                }
                (vec![], item.clone())
            }
            "transpose" if !vector => (
                vec![],
                sized(item.clone(), vec![dims[1].clone(), dims[0].clone()]),
            ),
            "dot" | "matmul" | "mul_vec" => {
                super::arity(name, 1, args.len())?;
                let other = self.expr(&args[0])?;
                let other = self.inf.resolve(&other);
                if other == Ty::Never {
                    return Ok(Ty::Never);
                }
                let shape_error = || {
                    Diagnostic::new(
                        "SHK-T009",
                        args[0].span,
                        format!("{} shape mismatch: {ty} and {other}", name.text),
                    )
                };
                let Ty::Sized(rhs, right) = &other else {
                    return Err(shape_error());
                };
                // The inner dimensions meet: N of the receiver and the
                // length (or rows) of the argument.
                let (inner, result_dims) = match (name.text.as_str(), dims.len(), right.len()) {
                    ("dot", 1, 1) => (&right[0], None),
                    ("mul_vec", 2, 1) => (&right[0], Some(vec![dims[0].clone()])),
                    ("matmul", 2, 2) => (&right[0], Some(vec![dims[0].clone(), right[1].clone()])),
                    _ => return Err(shape_error()),
                };
                let k = &dims[dims.len() - 1];
                if matches!((self.inf.follow(k), self.inf.follow(inner)), (Ty::Nat(a), Ty::Nat(b)) if a != b)
                {
                    return Err(shape_error());
                }
                self.inf
                    .unify(k, inner, args[0].span)
                    .map_err(|_| shape_error())?;
                let product = element("*", item, rhs, name.span)?;
                let total = self.sum_of(&product, name.span)?;
                return Ok(match result_dims {
                    None => total,
                    Some(dims) => sized(total, dims),
                });
            }
            _ => return Err(self.unknown_method(name, ty)),
        };
        self.apply(name, Ty::pure_fn(params, Box::new(result)), args)
    }

    /// The type of a sum of elements of type `t`, which must add to itself.
    fn sum_of(&mut self, t: &Ty, span: Span) -> Fallible<Ty> {
        let t = self.inf.resolve(t);
        let total = element("+", &t, &t, span)?;
        if total != t {
            return Err(Diagnostic::new(
                "SHK-T010",
                span,
                format!("elements of type {t} do not add to {t}"),
            ));
        }
        Ok(t)
    }

    /// An operand checked beside `other`: an array literal next to a vector
    /// or a matrix is checked as one of the same shape.
    pub(super) fn shaped_operand(&mut self, e: &Expr, other: &Ty) -> Fallible<Ty> {
        if matches!(e.kind, ExprKind::Array(_))
            && let Ty::Sized(_, dims) = self.inf.resolve(other)
        {
            let item = self.inf.fresh();
            self.hint = Some(Ty::Sized(Box::new(item), dims));
        }
        self.expr(e)
    }
}
