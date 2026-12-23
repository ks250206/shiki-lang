//! Shared scientific runtime. Lower precision tensors round on construction and after
//! each operation. Shape, unit and precision survive copies and printing.
use crate::{
    autodiff as ad, linear,
    tensor::{self, Kernel},
};

use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Dtype, Fallible, Literal, Numeric, Span};
use std::sync::Arc;

#[cfg(all(feature = "gpu", not(target_family = "wasm")))]
use crate::gpu::Values;
#[cfg(not(all(feature = "gpu", not(target_family = "wasm"))))]
type Values = HostValues;

/// Row-major F64 lanes, also the widened (already rounded) elements
/// exposed by Tensor[F32, ...]. The GPU uses this as its host mirror.
#[derive(Clone)]
pub struct HostValues(pub Arc<crate::array::Packed>);
impl From<Vec<f64>> for HostValues {
    fn from(xs: Vec<f64>) -> Self {
        let mut p = crate::array::Packed::empty(crate::array::Kind::Float);
        p.data = xs.into_iter().map(f64::to_bits).collect();
        Self(Arc::new(p))
    }
}
impl std::ops::Deref for HostValues {
    type Target = [f64];
    fn deref(&self) -> &[f64] {
        let words = &self.0.data;
        const {
            assert!(std::mem::align_of::<u64>() >= std::mem::align_of::<f64>());
        }
        // SAFETY: both elements are 8 bytes, the alignment is checked
        // above and every bit pattern is an IEEE-754 value. The slice
        // borrows immutable Arc storage. Array writes use make_mut.
        unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len()) }
    }
}
impl std::fmt::Debug for HostValues {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self[..].fmt(f)
    }
}
impl PartialEq for HostValues {
    fn eq(&self, other: &Self) -> bool {
        self[..] == other[..]
    }
}
impl HostValues {
    pub fn packed(&self) -> Arc<crate::array::Packed> {
        self.0.clone()
    }
}

pub(super) fn storage(values: Vec<f64>) -> Values {
    values.into()
}

#[derive(Clone)]
pub struct Data {
    pub spec: Numeric,
    pub values: Values,
    pub nodes: Option<Vec<usize>>,
}

impl PartialEq for Data {
    fn eq(&self, other: &Self) -> bool {
        self.spec == other.spec && self.values == other.values
    }
}

pub(super) fn transpose<T: Copy>(a: &[T], m: usize, n: usize) -> Vec<T> {
    let mut out = a.to_vec();
    for i in 0..m {
        for j in 0..n {
            out[j * m + i] = a[i * n + j];
        }
    }
    out
}

pub(super) fn matmul(
    _dtype: Dtype,
    a: &[f64],
    b: &[f64],
    dims: [usize; 3],
) -> Result<Vec<f64>, &'static str> {
    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    if crate::gpu::active() {
        return crate::gpu::matmul(_dtype, a, b, dims).map_err(|_| "GPU matrix product failed");
    }
    let [m, k, n] = dims;
    let mut out = vec![0.; m * n];
    if m == 0 || k == 0 || n == 0 {
        return Ok(out);
    }
    const JB: usize = 64;
    for j0 in (0..n).step_by(JB) {
        let j1 = (j0 + JB).min(n);
        let jlen = j1 - j0;
        let mut i = 0;
        while i + 4 <= m {
            let (a0, rest) = a[i * k..(i + 4) * k].split_at(k);
            let (a1, rest) = rest.split_at(k);
            let (a2, a3) = rest.split_at(k);
            let (o0, rest) = out[i * n..(i + 4) * n].split_at_mut(n);
            let (o1, rest) = rest.split_at_mut(n);
            let (o2, o3) = rest.split_at_mut(n);
            let c0 = &mut o0[j0..j1];
            let c1 = &mut o1[j0..j1];
            let c2 = &mut o2[j0..j1];
            let c3 = &mut o3[j0..j1];
            for t in 0..k {
                let bt = &b[t * n + j0..t * n + j1];
                let x0 = a0[t];
                let x1 = a1[t];
                let x2 = a2[t];
                let x3 = a3[t];
                for j in 0..jlen {
                    let bv = bt[j];
                    c0[j] += x0 * bv;
                    c1[j] += x1 * bv;
                    c2[j] += x2 * bv;
                    c3[j] += x3 * bv;
                }
            }
            i += 4;
        }
        while i < m {
            let ai = &a[i * k..(i + 1) * k];
            let ci = &mut out[i * n + j0..i * n + j1];
            for t in 0..k {
                let x = ai[t];
                let bt = &b[t * n + j0..t * n + j1];
                for j in 0..jlen {
                    ci[j] += x * bt[j];
                }
            }
            i += 1;
        }
    }
    Ok(out)
}

pub(crate) fn round(dtype: Dtype, x: f64) -> f64 {
    dtype.round(x)
}
fn data(spec: Numeric, values: Vec<f64>) -> V {
    tracked(spec, values, None)
}

pub(super) fn tracked(spec: Numeric, mut values: Vec<f64>, nodes: Option<Vec<usize>>) -> V {
    if let Numeric::Tensor(dt, _) = &spec
        && *dt != Dtype::F64
    {
        for x in &mut values {
            *x = round(*dt, *x);
        }
    }
    if nodes.is_some() {
        ad::check_tensor(&values);
    }
    V::Data(Arc::new(Data {
        spec,
        values: storage(values),
        nodes,
    }))
}

fn elements(spec: Numeric, values: impl Iterator<Item = V>) -> V {
    let (xs, ids): (Vec<_>, Vec<_>) = values.map(|x| (x.float().unwrap(), ad::node(&x))).unzip();
    let active = ids.iter().any(|i| *i != ad::CONSTANT);
    tracked(spec, xs, active.then_some(ids))
}
fn float(x: f64) -> V {
    V::Lit(Literal::Float(x))
}
fn text(s: String) -> V {
    V::Lit(Literal::String(s.into()))
}
fn scalar(x: &V) -> f64 {
    if matches!(x, V::Tracked(..)) {
        crate::autodiff::unsupported();
    }
    x.float().expect("checked F64")
}
fn error(span: Span, msg: &str) -> Diagnostic {
    Diagnostic::new("SHK-R008", span, msg)
}

// Use the rounded exponent to choose the notation, including a carry to
// the next decade. Both formats round the original binary64 value once.
fn significant(x: f64, digits: usize) -> String {
    let scientific = format!("{:.*e}", digits - 1, x);
    let Some((_, exponent)) = scientific.split_once('e') else {
        return scientific;
    };
    let e: i32 = exponent.parse().unwrap();
    if (-4..digits as i32).contains(&e) {
        format!("{:.*}", (digits as i32 - 1 - e) as usize, x)
    } else {
        scientific
    }
}

pub fn construct(spec: Numeric, input: V, csv: bool, s: Span) -> Fallible<V> {
    match &spec {
        Numeric::Complex(_) => unreachable!("Complex uses a two-argument call"),
        Numeric::Quantity(_) => Ok(data(spec, vec![scalar(&input)])),
        Numeric::Tensor(dt, shape) if csv => {
            let V::Lit(Literal::String(src)) = input else {
                unreachable!()
            };
            let bad = |msg: &str| V::variant("Err", vec![text(msg.into())], s);
            let mut items = Vec::new();
            for row in src.lines() {
                let n = items.len();
                for field in row.split(',') {
                    let Ok(x) = field.trim().parse::<f64>() else {
                        return bad("invalid numeric cell");
                    };
                    if !round(*dt, x).is_finite() {
                        return bad("non-finite numeric cell");
                    }
                    items.push(x);
                    if items.len() - n > shape[1] {
                        return bad("wrong column count");
                    }
                }
                if items.len() - n != shape[1] {
                    return bad("wrong column count");
                }
                if items.len() > shape[0] * shape[1] {
                    return bad("wrong row count");
                }
            }
            if items.len() != shape[0] * shape[1] {
                return bad("wrong row count");
            }
            V::variant("Ok", vec![data(spec, items)], s)
        }
        Numeric::Tensor(_, shape) => {
            let V::Array(xs, _) = input else {
                unreachable!()
            };
            if xs.len() != shape.iter().product::<usize>() {
                return Err(error(s, "tensor element count mismatch"));
            }
            match &xs {
                crate::array::Buffer::Packed(p)
                    if p.kind == crate::array::Kind::Float
                        && matches!(spec, Numeric::Tensor(Dtype::F64, _)) =>
                {
                    let values = HostValues(p.clone());
                    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                    let values = values.into();
                    Ok(V::Data(Arc::new(Data {
                        spec,
                        values,
                        nodes: None,
                    })))
                }
                crate::array::Buffer::Packed(p) if p.kind == crate::array::Kind::Float => Ok(data(
                    spec,
                    p.data.iter().map(|&w| f64::from_bits(w)).collect(),
                )),
                _ if xs.iter().any(|v| matches!(v, V::Tracked(..))) => {
                    Ok(elements(spec, xs.iter().cloned()))
                }
                _ => Ok(data(spec, xs.iter().map(scalar).collect())),
            }
        }
    }
}

fn operation(op: &str, a: f64, b: f64) -> f64 {
    match op {
        "+" => a + b,
        "-" => a - b,
        "*" => a * b,
        "/" => a / b,
        _ => unreachable!("checked operator"),
    }
}

fn binary_kernel(op: &str) -> Kernel {
    match op {
        "+" => Kernel::Add,
        "-" => Kernel::Sub,
        "*" => Kernel::Mul,
        "/" => Kernel::Div,
        _ => unreachable!("checked tensor operation"),
    }
}

pub(crate) fn cpu(op: &str, a: &[f64], b: &[f64]) -> Vec<f64> {
    assert_eq!(a.len(), b.len());
    let mut out = vec![0.; a.len()];
    match op {
        "+" => {
            for ((dst, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *dst = x + y;
            }
        }
        "-" => {
            for ((dst, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *dst = x - y;
            }
        }
        "*" => {
            for ((dst, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *dst = x * y;
            }
        }
        "/" => {
            for ((dst, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *dst = x / y;
            }
        }
        _ => unreachable!("checked operator"),
    }
    out
}

pub fn complex(parts: &[V]) -> V {
    let unit = match &parts[0] {
        V::Data(d) => match d.spec {
            Numeric::Quantity(unit) => Some(unit),
            _ => unreachable!(),
        },
        _ => None,
    };
    if unit.is_none() && parts.iter().any(|p| matches!(p, V::Tracked(..))) {
        return elements(Numeric::Complex(None), parts.iter().cloned());
    }
    let values = parts
        .iter()
        .map(|part| match part {
            V::Data(x) => {
                if x.nodes.is_some() {
                    ad::unsupported();
                }
                x.values[0]
            }
            _ => scalar(part),
        })
        .collect();
    data(Numeric::Complex(unit), values)
}

// Normalize both pairs to keep finite quotients when squaring would underflow
// or overflow, including the case where both components are near f64::MAX.
fn divide(a: f64, b: f64, c: f64, d: f64) -> (f64, f64) {
    let scale = c.abs().max(d.abs());
    let (x, y) = (c / scale, d / scale);
    let den = x * x + y * y;
    let prescale = scale >= 1.0 || a.abs().max(b.abs()) <= scale;
    let (a, b) = if prescale {
        (a / scale, b / scale)
    } else {
        (a, b)
    };
    let (re, im) = (a * (x / den) + b * (y / den), b * (x / den) - a * (y / den));
    if prescale {
        (re, im)
    } else {
        (re / scale, im / scale)
    }
}

impl Data {
    pub(crate) fn reshape(&self, spec: Numeric) -> V {
        V::Data(Arc::new(Self {
            spec,
            ..self.clone()
        }))
    }

    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    pub(crate) fn resident(spec: Numeric, values: Values) -> V {
        V::Data(Arc::new(Self {
            spec,
            values,
            nodes: None,
        }))
    }

    /// A tensor of this shape from F64 elements, tracked or not, rounded
    /// to the tensor's dtype.
    pub(crate) fn with_elements(&self, values: Vec<V>) -> V {
        elements(self.spec.clone(), values.into_iter())
    }

    /// An F64 scalar as the other operand of an operation on this tensor, for
    /// `host_binary`. The lanes share its tape node and are not rounded to
    /// the dtype.
    pub(crate) fn broadcast(&self, scalar: &V) -> Option<Data> {
        if !matches!(self.spec, Numeric::Tensor(..)) || matches!(scalar, V::Data(_)) {
            return None;
        }
        let (n, node) = (self.values.len(), ad::node(scalar));
        Some(Data {
            spec: self.spec.clone(),
            values: storage(vec![scalar.float()?; n]),
            nodes: (node != ad::CONSTANT).then(|| vec![node; n]),
        })
    }

    /// An operation with a `broadcast` operand. It and its derivatives stay
    /// in F64 on the host even while a GPU is active (ADR 0145): the device
    /// would round the scalar to the dtype first.
    pub(crate) fn host_binary(&self, op: &str, b: &Data) -> V {
        let v = cpu(op, &self.values, &b.values);
        let nodes = ad::layer(binary_kernel(op), self, Some(b), &v, v.len(), true);
        tracked(self.spec.clone(), v, nodes)
    }

    pub(crate) fn element(&self, i: usize) -> V {
        match &self.nodes {
            Some(nodes) if nodes[i] != ad::CONSTANT => V::Tracked(self.values[i], nodes[i]),
            _ => float(self.values[i]),
        }
    }

    fn kernel(&self, op: Kernel, rhs: Option<&Data>, rows: bool, span: Span) -> Fallible<V> {
        let Numeric::Tensor(dtype, shape) = &self.spec else {
            unreachable!()
        };
        #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
        if crate::gpu::active() && !crate::gpu::supports(*dtype) {
            return Err(Diagnostic::new(
                if *dtype == Dtype::F64 {
                    "SHK-B002"
                } else {
                    "SHK-B001"
                },
                span,
                "GPU tensor operations require F32 or F64 (F64 requires SHADER_F64)",
            ));
        }
        let width = if rows {
            *shape.last().unwrap()
        } else {
            self.values.len()
        };
        #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
        if crate::gpu::active() {
            let v = crate::gpu::kernel(*dtype, op, &self.values, rhs.map(|b| &b.values), width)
                .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
            // Tracked operations save a finite primal on the host, but the
            // next dispatch can still bind the original device allocation.
            let nodes = if self.nodes.is_some() || rhs.is_some_and(|b| b.nodes.is_some()) {
                ad::layer(op, self, rhs, &v, width, false)
            } else {
                None
            };
            if op.reduction() && !rows {
                return Ok(match nodes {
                    Some(ids) => V::Tracked(v[0], ids[0]),
                    None => float(v[0]),
                });
            }
            let spec = if op.reduction() {
                Numeric::Tensor(*dtype, vec![shape[0]])
            } else {
                self.spec.clone()
            };
            return Ok(V::Data(Arc::new(Self {
                spec,
                values: v,
                nodes,
            })));
        }
        let v = tensor::compute(
            *dtype,
            op,
            &self.values,
            rhs.map_or(&[], |b| &b.values[..]),
            width,
        )
        .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
        let nodes = ad::layer(op, self, rhs, &v, width, false);
        if op.reduction() && !rows {
            return Ok(match nodes {
                Some(ids) => V::Tracked(v[0], ids[0]),
                None => float(v[0]),
            });
        }
        let spec = if op.reduction() {
            Numeric::Tensor(*dtype, vec![shape[0]])
        } else {
            self.spec.clone()
        };
        Ok(tracked(spec, v, nodes))
    }

    pub fn scale(&self, op: &str, k: f64) -> V {
        if self.nodes.is_some() {
            return elements(
                self.spec.clone(),
                (0..self.values.len()).map(|i| ad::binary(op, &self.element(i), &float(k))),
            );
        }
        data(
            self.spec.clone(),
            self.values.iter().map(|x| operation(op, *x, k)).collect(),
        )
    }

    pub fn scale_tracked(&self, op: &str, k: &V) -> V {
        elements(
            self.spec.clone(),
            (0..self.values.len()).map(|i| ad::binary(op, &self.element(i), k)),
        )
    }

    fn complex_binary(&self, op: &str, other: &Data, span: Span) -> Fallible<V> {
        let spec = if matches!(op, "+" | "-") {
            self.spec.clone()
        } else {
            self.spec
                .product(op, &other.spec)
                .ok_or_else(|| error(span, "unit overflow"))?
        };
        if self.nodes.is_some() || other.nodes.is_some() {
            if !matches!(spec, Numeric::Complex(None)) {
                ad::unsupported();
            } else {
                let a = self.element(0);
                let b = if self.values.len() > 1 {
                    self.element(1)
                } else {
                    float(0.0)
                };
                let c = other.element(0);
                let d = if other.values.len() > 1 {
                    other.element(1)
                } else {
                    float(0.0)
                };
                let (re, im) = match op {
                    "+" => (ad::binary("+", &a, &c), ad::binary("+", &b, &d)),
                    "-" => (ad::binary("-", &a, &c), ad::binary("-", &b, &d)),
                    "*" if other.values.len() == 1 => {
                        (ad::binary("*", &a, &c), ad::binary("*", &b, &c))
                    }
                    "*" if self.values.len() == 1 => {
                        (ad::binary("*", &a, &c), ad::binary("*", &a, &d))
                    }
                    "*" => (
                        ad::binary("-", &ad::binary("*", &a, &c), &ad::binary("*", &b, &d)),
                        ad::binary("+", &ad::binary("*", &a, &d), &ad::binary("*", &b, &c)),
                    ),
                    "/" if other.values.len() == 1 => {
                        (ad::binary("/", &a, &c), ad::binary("/", &b, &c))
                    }
                    "/" => {
                        let den =
                            ad::binary("+", &ad::binary("*", &c, &c), &ad::binary("*", &d, &d));
                        let num_re =
                            ad::binary("+", &ad::binary("*", &a, &c), &ad::binary("*", &b, &d));
                        let num_im =
                            ad::binary("-", &ad::binary("*", &b, &c), &ad::binary("*", &a, &d));
                        (
                            ad::binary("/", &num_re, &den),
                            ad::binary("/", &num_im, &den),
                        )
                    }
                    _ => unreachable!(),
                };
                return Ok(elements(spec, [re, im].into_iter()));
            }
        }
        let [a, c] = [self.values[0], other.values[0]];
        let b = self.values.get(1).copied().unwrap_or(0.);
        let d = other.values.get(1).copied().unwrap_or(0.);
        let (re, im) = match op {
            "+" => (a + c, b + d),
            "-" => (a - c, b - d),
            "*" if other.values.len() == 1 => (a * c, b * c),
            "*" if self.values.len() == 1 => (a * c, a * d),
            "*" => (a * c - b * d, a * d + b * c),
            "/" if other.values.len() == 1 => (a / c, b / c),
            "/" => divide(a, b, c, d),
            _ => unreachable!(),
        };
        Ok(data(spec, vec![re, im]))
    }

    pub fn binary(&self, op: &str, b: &Data, span: Span) -> Fallible<V> {
        match (&self.spec, &b.spec) {
            (Numeric::Complex(_), _) | (_, Numeric::Complex(_)) => self.complex_binary(op, b, span),
            (Numeric::Quantity(a), Numeric::Quantity(rhs)) => {
                let unit = a
                    .combine(op, *rhs)
                    .ok_or_else(|| error(span, "incompatible units"))?;
                Ok(data(
                    Numeric::Quantity(unit),
                    vec![operation(op, self.values[0], b.values[0])],
                ))
            }
            (Numeric::Tensor(..), Numeric::Tensor(..)) if self.spec == b.spec => {
                self.kernel(binary_kernel(op), Some(b), false, span)
            }
            _ => Err(error(span, "incompatible scientific values")),
        }
    }
    pub fn method(&self, op: &str, args: &[V], s: Span) -> Fallible<V> {
        if op == "is_finite" {
            return Ok(V::Lit(Literal::Bool(
                self.values.iter().all(|x| x.is_finite()),
            )));
        }
        if let Numeric::Complex(unit) = self.spec {
            if unit.is_none() && self.nodes.is_some() {
                let re = self.element(0);
                let im = self.element(1);
                return Ok(match op {
                    "real" => re,
                    "imag" => im,
                    "abs" => ad::binary("hypot", &re, &im),
                    "arg" => ad::binary("atan2", &im, &re),
                    "conj" => {
                        let neg_im = match &im {
                            V::Tracked(x, id) => ad::unary(-*x, *id, -1.0),
                            _ => float(-im.float().unwrap()),
                        };
                        elements(self.spec.clone(), [re, neg_im].into_iter())
                    }
                    _ => unreachable!(),
                });
            }
            if self.nodes.is_some() {
                ad::unsupported();
            }
            let (re, im) = (self.values[0], self.values[1]);
            let part = match op {
                "real" => re,
                "imag" => im,
                "abs" => crate::fmath::hypot(re, im),
                "arg" => return Ok(float(crate::fmath::atan2(im, re))),
                "conj" => return Ok(data(self.spec.clone(), vec![re, -im])),
                _ => unreachable!(),
            };
            return Ok(match unit {
                Some(d) => data(Numeric::Quantity(d), vec![part]),
                None => float(part),
            });
        }
        if let Numeric::Quantity(dim) = self.spec {
            let x = self.values[0];
            return Ok(match op {
                "value" => float(x),
                "abs" => data(self.spec.clone(), vec![x.abs()]),
                "sqrt" => data(Numeric::Quantity(dim.sqrt().unwrap()), vec![x.sqrt()]),
                "pow" | "powi" => {
                    let n = args[0].integer();
                    let unit = dim.pow(n as i16).expect("checked quantity power");
                    data(Numeric::Quantity(unit), vec![crate::basics::powi(x, n)])
                }
                "min" | "max" => {
                    let V::Data(other) = &args[0] else {
                        unreachable!()
                    };
                    let y = other.values[0];
                    let choose_y = x.is_nan() || if op == "min" { y < x } else { y > x };
                    data(self.spec.clone(), vec![if choose_y { y } else { x }])
                }
                "@to" | "@format_unit" => {
                    let V::Data(scale) = &args[0] else {
                        unreachable!()
                    };
                    let value = (x - scalar(&args[1])) / scale.values[0];
                    if op == "@to" {
                        float(value)
                    } else {
                        let digits = args[3].integer();
                        if !(1..=17).contains(&digits) {
                            return Err(Diagnostic::new(
                                "SHK-R007",
                                s,
                                "expected 1..17 significant digits",
                            ));
                        }
                        let number = significant(value, digits as usize);
                        let symbol = crate::operations::text_arg(&args[2..]);
                        text(format!("{number} {symbol}"))
                    }
                }
                _ => float(
                    x / op
                        .strip_prefix("in_")
                        .and_then(shiki_syntax::si_factor)
                        .unwrap(),
                ),
            });
        }
        let Numeric::Tensor(dt, shape) = &self.spec else {
            unreachable!()
        };
        let v = &self.values;
        if self.nodes.is_some() && op == "to_csv" {
            ad::unsupported();
        }
        Ok(match op {
            "with_data" => return construct(self.spec.clone(), args[0].clone(), false, s),
            "data" | "as_slice" => {
                let array = if self.nodes.is_none() {
                    V::Array(crate::array::Buffer::Packed(v.packed()), 1)
                } else {
                    V::array((0..v.len()).map(|i| self.element(i)).collect(), s)?
                };
                if op == "as_slice" {
                    crate::views::method(&array, op, &[], s)?
                } else {
                    array
                }
            }
            "stop_gradient" => V::Data(Arc::new(Self {
                spec: self.spec.clone(),
                values: v.clone(),
                nodes: None,
            })),
            "add_bias" => {
                let V::Data(b) = &args[0] else { unreachable!() };
                if self.nodes.is_none() && b.nodes.is_none() {
                    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                    if crate::gpu::active() {
                        let values = crate::gpu::run(
                            *dt,
                            crate::wgsl::Shader::AddBias,
                            &[v, &b.values],
                            &[],
                        )
                        .map_err(|e| Diagnostic::new("SHK-B002", s, e))?;
                        return Ok(Self::resident(self.spec.clone(), values));
                    }
                    let cols = shape[1];
                    let bias = b.values.iter();
                    let mut out = vec![0.0; v.len()];
                    for (dst_row, src_row) in out.chunks_exact_mut(cols).zip(v.chunks_exact(cols)) {
                        for ((d, &x), &bv) in dst_row.iter_mut().zip(src_row).zip(bias.clone()) {
                            *d = x + bv;
                        }
                    }
                    data(self.spec.clone(), out)
                } else {
                    elements(
                        self.spec.clone(),
                        (0..v.len())
                            .map(|i| ad::binary("+", &self.element(i), &b.element(i % shape[1]))),
                    )
                }
            }
            "relu" => return self.kernel(Kernel::Relu, None, false, s),
            "tanh" => return self.kernel(Kernel::Tanh, None, false, s),
            "exp" => return self.kernel(Kernel::Exp, None, false, s),
            "log" => return self.kernel(Kernel::Log, None, false, s),
            "sqrt" => return self.kernel(Kernel::Sqrt, None, false, s),
            "softmax" => return self.kernel(Kernel::Softmax, None, true, s),
            "sum" | "row_sum" => return self.kernel(Kernel::Sum, None, op == "row_sum", s),
            "mean" | "row_mean" => return self.kernel(Kernel::Mean, None, op == "row_mean", s),
            "max" | "row_max" => return self.kernel(Kernel::Max, None, op == "row_max", s),
            "shape" => V::packed_ints(shape.iter().map(|&n| n as i64).collect()),
            "to_csv" => {
                use std::fmt::Write;
                let cols = shape[1];
                let mut out = String::with_capacity(v.len().saturating_mul(12));
                for (r, row) in v.chunks(cols).enumerate() {
                    if r > 0 {
                        out.push('\n');
                    }
                    for (c, x) in row.iter().enumerate() {
                        if c > 0 {
                            out.push(',');
                        }
                        let _ = write!(out, "{x}");
                    }
                }
                text(out)
            }
            "transpose" => {
                let (m, n) = (shape[0], shape[1]);
                tracked(
                    Numeric::Tensor(*dt, vec![n, m]),
                    transpose(v, m, n),
                    self.nodes.as_ref().map(|x| transpose(x, m, n)),
                )
            }
            "inverse" | "determinant" | "lu" | "cholesky" | "eigh" | "svd" => {
                #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                if crate::gpu::active() {
                    return Err(Diagnostic::new(
                        "SHK-B001",
                        s,
                        format!("unsupported GPU {op}"),
                    ));
                }
                if self.nodes.is_some() {
                    ad::unsupported();
                }
                let (m, n) = (shape[0], shape[1]);
                let k = m.min(n);
                let matrix = |dims: Vec<usize>, values| data(Numeric::Tensor(*dt, dims), values);
                let square = |x| matrix(vec![n, n], x);
                let tuple = |xs| V::variant(shiki_syntax::TUPLE, xs, s);
                use linear::Factors::*;
                let value = match linear::factor(*dt, m, n, v, op) {
                    Err(msg) => return V::variant("Err", vec![text(msg.into())], s),
                    Ok(Determinant(x)) => float(x),
                    Ok(Square(x)) => square(x),
                    Ok(Lu(p, l, u)) => tuple(vec![square(p), square(l), square(u)])?,
                    Ok(Eigen(w, q)) => tuple(vec![matrix(vec![n], w), square(q)])?,
                    Ok(Svd(u, w, vt)) => tuple(vec![
                        matrix(vec![m, k], u),
                        matrix(vec![k], w),
                        matrix(vec![k, n], vt),
                    ])?,
                };
                V::variant("Ok", vec![value], s)?
            }
            "matmul" | "solve" | "least_squares" => {
                #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                if crate::gpu::active() && (op != "matmul" || !crate::gpu::supports(*dt)) {
                    return Err(Diagnostic::new(
                        if op == "matmul" && *dt == Dtype::F64 {
                            "SHK-B002"
                        } else {
                            "SHK-B001"
                        },
                        s,
                        format!(
                            "unsupported GPU {op} with {dt:?} (F64 matmul requires SHADER_F64)"
                        ),
                    ));
                }
                let V::Data(rhs) = &args[0] else {
                    unreachable!()
                };
                let Numeric::Tensor(_, right) = &rhs.spec else {
                    unreachable!()
                };
                if op != "matmul" {
                    if self.nodes.is_some() || rhs.nodes.is_some() {
                        ad::unsupported();
                    }
                    let mut out = right.clone();
                    out[0] = shape[1];
                    return match linear::solve(*dt, shape[0], shape[1], v, &rhs.values) {
                        Ok(x) => V::variant("Ok", vec![data(Numeric::Tensor(*dt, out), x)], s),
                        Err(msg) => V::variant("Err", vec![text(msg.into())], s),
                    };
                }
                let (m, k, n) = (shape[0], shape[1], right[1]);
                // A const-generic product may be an intermediate whose full
                // size only becomes known after type argument substitution.
                let result = Numeric::tensor(*dt, vec![m, n], s)?;
                let dims = [m, k, n];
                #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                if crate::gpu::active() {
                    let values =
                        crate::gpu::run(*dt, crate::wgsl::Shader::Matmul, &[v, &rhs.values], &dims)
                            .map_err(|e| Diagnostic::new("SHK-B002", s, e))?;
                    let nodes = ad::product(self, rhs, dims);
                    if nodes.is_some() {
                        ad::check_tensor(&values)
                    }
                    return Ok(V::Data(Arc::new(Self {
                        spec: result,
                        values,
                        nodes,
                    })));
                }
                let out = matmul(*dt, v, &rhs.values, dims)
                    .map_err(|e| Diagnostic::new("SHK-B002", s, e))?;
                let nodes = ad::product(self, rhs, dims);
                tracked(result, out, nodes)
            }
            _ => unreachable!("checked scientific method"),
        })
    }
}

// In-place radix-2 Cooley–Tukey after a bit-reversal permutation.
// The inverse halves each butterfly's inputs to avoid overflowing the
// unnormalised sum when the final inverse coefficient is representable.
fn radix2(xs: &mut [(f64, f64)], inverse: bool) {
    let n = xs.len();
    if n == 1 {
        return;
    }
    let shift = usize::BITS - n.ilog2();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            xs.swap(i, j);
        }
    }
    let sign = if inverse { 1.0 } else { -1.0 };
    let scale = if inverse { 0.5 } else { 1.0 };
    let half_n = n / 2;
    let mut twiddles = Vec::with_capacity(half_n);
    for j in 0..half_n {
        let (sin, cos) = if j == 0 {
            (0.0, 1.0)
        } else if 4 * j == n {
            (sign, 0.0)
        } else {
            let angle = sign * std::f64::consts::TAU * j as f64 / n as f64;
            (crate::fmath::sin(angle), crate::fmath::cos(angle))
        };
        twiddles.push((cos, sin));
    }
    let mut width = 2;
    while width <= n {
        let half = width / 2;
        let stride = n / width;
        if width >= 64 {
            for pair in xs.chunks_exact_mut(width) {
                let (lo, hi) = pair.split_at_mut(half);
                for j in 0..half {
                    let (cos, sin) = twiddles[j * stride];
                    let (a, b) = lo[j];
                    let (c, d) = hi[j];
                    let (a, b, c, d) = (a * scale, b * scale, c * scale, d * scale);
                    let (re, im) = (cos * c - sin * d, sin * c + cos * d);
                    lo[j] = (a + re, b + im);
                    hi[j] = (a - re, b - im);
                }
            }
        } else {
            for j in 0..half {
                let (cos, sin) = twiddles[j * stride];
                for pair in xs.chunks_exact_mut(width) {
                    let (a, b) = pair[j];
                    let (c, d) = pair[j + half];
                    let (a, b, c, d) = (a * scale, b * scale, c * scale, d * scale);
                    let (re, im) = (cos * c - sin * d, sin * c + cos * d);
                    pair[j] = (a + re, b + im);
                    pair[j + half] = (a - re, b - im);
                }
            }
        }
        width *= 2;
    }
}

// Bluestein's identity 2jk = j² + k² - (j-k)² turns the length-N DFT
// into one linear convolution. The embedded chirp has both positive and
// negative indices. The padded length never changes the frequency grid.
fn bluestein(xs: &mut [(f64, f64)], inverse: bool) {
    let n = xs.len();
    let size = (2 * n - 1).next_power_of_two();
    let mul = |(a, b): (f64, f64), (c, d): (f64, f64)| (a * c - b * d, a * d + b * c);
    let mut kernel = vec![(0., 0.); size];
    let mut signal = kernel.clone();
    // Keep the two forward transforms and pointwise product in range even
    // if the input is near f64::MAX. Apply any inverse normalization first.
    let scale = xs
        .iter()
        .fold(0_f64, |m, (x, y)| m.max(x.abs()).max(y.abs()));
    if scale == 0. {
        return;
    }
    let sign = if inverse { 1. } else { -1. };
    for k in 0..n {
        // Reducing the phase before conversion avoids cancellation at high k.
        let phase = (k as u64 * k as u64) % (2 * n as u64);
        let angle = sign * std::f64::consts::PI * phase as f64 / n as f64;
        let (s, c) = (crate::fmath::sin(angle), crate::fmath::cos(angle));
        let (a, b) = xs[k];
        xs[k] = (c, s);
        signal[k] = mul((a / scale, b / scale), xs[k]);
        kernel[k] = (c, -s);
        if k > 0 {
            kernel[size - k] = kernel[k];
        }
    }
    radix2(&mut signal, false);
    radix2(&mut kernel, false);
    for (x, h) in signal.iter_mut().zip(kernel) {
        *x = mul(*x, h);
    }
    radix2(&mut signal, true);
    let divisor = if inverse { n as f64 } else { 1. };
    for (x, v) in xs.iter_mut().zip(signal) {
        let (a, b) = mul(*x, v);
        *x = (a / divisor * scale, b / divisor * scale);
    }
}

pub(crate) fn window(xs: &crate::array::Buffer, kind: &str, span: Span) -> Fallible<V> {
    let bad = |message: &str| V::variant("Err", vec![text(message.into())], span);
    let n = xs.len();
    if !(1..=65536).contains(&n) {
        return bad("window length must be from 1 to 65536");
    }
    // Periodic windows, not symmetric FIR windows. A singleton has weight 1.
    let (a, b, c) = match kind {
        "rectangular" => (1., 0., 0.),
        "hann" => (0.5, 0.5, 0.),
        "hamming" => (0.54, 0.46, 0.),
        "blackman" => (0.42, 0.50, 0.08),
        _ => return bad("unknown window: expected rectangular, hann, hamming or blackman"),
    };
    if let crate::array::Buffer::Packed(p) = xs
        && p.kind == crate::array::Kind::Float
    {
        let mut out = Vec::with_capacity(n);
        for (k, &w) in p.data.iter().enumerate() {
            let v = f64::from_bits(w);
            if !v.is_finite() {
                return bad("non-finite window input");
            }
            let weight = if n == 1 {
                1.
            } else {
                let phase = std::f64::consts::TAU * k as f64 / n as f64;
                (a - b * crate::fmath::cos(phase) + c * crate::fmath::cos(2. * phase)).clamp(0., 1.)
            };
            out.push(v * weight);
        }
        return V::variant("Ok", vec![V::packed_floats(out)], span);
    }
    let mut values = Vec::with_capacity(n);
    for (k, x) in xs.iter().enumerate() {
        let phase = std::f64::consts::TAU * k as f64 / n as f64;
        let weight = if n == 1 {
            1.
        } else {
            (a - b * crate::fmath::cos(phase) + c * crate::fmath::cos(2. * phase)).clamp(0., 1.)
        };
        let value = match x {
            V::Lit(Literal::Narrow(dt, v)) => {
                if !v.is_finite() {
                    return bad("non-finite window input");
                }
                V::Lit(Literal::Narrow(*dt, dt.round(v * weight)))
            }
            V::Data(d) => {
                if d.nodes.is_some() {
                    ad::unsupported();
                }
                if !d.values.iter().all(|x| x.is_finite()) {
                    return bad("non-finite window input");
                }
                data(
                    d.spec.clone(),
                    d.values.iter().map(|v| v * weight).collect(),
                )
            }
            _ => {
                let v = scalar(x);
                if !v.is_finite() {
                    return bad("non-finite window input");
                }
                float(v * weight)
            }
        };
        values.push(value);
    }
    V::variant("Ok", vec![V::array(values, span)?], span)
}

pub(crate) fn fft_transform(xs: &mut [(f64, f64)], inverse: bool) {
    if xs.len().is_power_of_two() {
        radix2(xs, inverse);
    } else {
        bluestein(xs, inverse);
    }
}

pub(crate) fn fourier(xs: &crate::array::Buffer, op: &str, span: Span) -> Fallible<V> {
    let inverse = op == "ifft";
    let bad = |msg: &str| V::variant("Err", vec![text(msg.into())], span);
    if !(1..=65536).contains(&xs.len()) {
        return bad("FFT length must be from 1 to 65536");
    }
    if op == "rfft"
        && matches!(xs, crate::array::Buffer::Values(vs) if vs.iter().any(|v| matches!(v, V::Tracked(..))))
    {
        let mut values = Vec::with_capacity(xs.len());
        let mut nodes = Vec::with_capacity(xs.len());
        for v in xs.iter() {
            let x = v.float().expect("checked rfft F64 input");
            if !x.is_finite() {
                return bad("non-finite FFT input");
            }
            values.push(x);
            nodes.push(ad::node(v));
        }
        let Some(bins) = ad::rfft(nodes, &values) else {
            return bad("non-finite FFT result");
        };
        let output = bins
            .into_iter()
            .map(|(re, im, re_id, im_id)| {
                let ids =
                    (re_id != ad::CONSTANT || im_id != ad::CONSTANT).then_some(vec![re_id, im_id]);
                tracked(Numeric::Complex(None), vec![re, im], ids)
            })
            .collect();
        return V::variant("Ok", vec![V::array(output, span)?], span);
    }
    let mut buffer = Vec::with_capacity(xs.len());
    let unit = if let crate::array::Buffer::Dense(d) = xs {
        use crate::array::Lanes;
        match &d.lanes {
            Lanes::Complex(v) => buffer.extend(v.iter().map(|&[re, im]| (re, im))),
            Lanes::F32(v) => buffer.extend(v.iter().map(|&x| (f64::from(x), 0.))),
        }
        if buffer.iter().any(|(a, b)| !a.is_finite() || !b.is_finite()) {
            return bad("non-finite FFT input");
        }
        None
    } else if let crate::array::Buffer::Packed(p) = xs
        && p.kind == crate::array::Kind::Float
    {
        for &w in &p.data {
            let re = f64::from_bits(w);
            if !re.is_finite() {
                return bad("non-finite FFT input");
            }
            buffer.push((re, 0.0));
        }
        None
    } else {
        let unit = match &xs[0] {
            V::Lit(Literal::Narrow(..) | Literal::Float(_)) | V::Tracked(..) => None,
            V::Data(d) => match d.spec {
                Numeric::Complex(dim) => dim,
                Numeric::Quantity(dim) => Some(dim),
                _ => unreachable!("checked FFT input"),
            },
            _ => unreachable!("checked FFT input"),
        };
        for v in xs.iter() {
            let (re, im) = match v {
                V::Data(d) => {
                    if d.nodes.is_some() {
                        ad::unsupported();
                    }
                    (d.values[0], d.values.get(1).copied().unwrap_or(0.0))
                }
                V::Lit(Literal::Narrow(_, v)) => (*v, 0.),
                _ => (scalar(v), 0.0),
            };
            if !re.is_finite() || !im.is_finite() {
                return bad("non-finite FFT input");
            }
            buffer.push((re, im));
        }
        unit
    };
    if xs.len().is_power_of_two() {
        radix2(&mut buffer, inverse);
    } else {
        bluestein(&mut buffer, inverse);
    }
    if buffer.iter().any(|(a, b)| !a.is_finite() || !b.is_finite()) {
        return bad("non-finite FFT result");
    }
    if op == "rfft" {
        buffer.truncate(xs.len() / 2 + 1);
        buffer[0].1 = 0.;
        if xs.len().is_multiple_of(2) {
            buffer[xs.len() / 2].1 = 0.;
        }
    }
    if unit.is_none() {
        let lanes = crate::array::Lanes::Complex(buffer.into_iter().map(|(a, b)| [a, b]).collect());
        return V::variant(
            "Ok",
            vec![V::Array(crate::array::Buffer::dense(lanes), 1)],
            span,
        );
    }
    let output = buffer
        .into_iter()
        .map(|(a, b)| data(Numeric::Complex(unit), vec![a, b]))
        .collect();
    V::variant("Ok", vec![V::array(output, span)?], span)
}
