//! Shared scientific runtime. Lower precision tensors round on construction and after
//! each operation. Shape, unit and precision survive copies and printing.
use crate::{
    autodiff as ad, linear,
    tensor::{self, Kernel},
};

use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Dtype, Fallible, Literal, Numeric, Span};
use std::sync::Arc;

#[derive(Clone)]
pub struct Data {
    pub spec: Numeric,
    pub values: Vec<f64>,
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
    for i in 0..m {
        for t in 0..k {
            for j in 0..n {
                out[i * n + j] += a[i * k + t] * b[t * n + j];
            }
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
        values,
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
    V::Lit(Literal::String(s))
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
            if xs.iter().any(|v| matches!(v, V::Tracked(..))) {
                Ok(elements(spec, xs.iter().cloned()))
            } else {
                Ok(data(spec, xs.iter().map(scalar).collect()))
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

pub(crate) fn cpu(op: &str, a: &[f64], b: &[f64]) -> Vec<f64> {
    assert_eq!(a.len(), b.len());
    let mut out = vec![0.; a.len()];
    let mut i = 0;
    #[cfg(target_arch = "x86_64")]
    {
        use std::arch::x86_64::*;
        // SAFETY: SSE2 is baseline on x86-64. Each unaligned load and store
        // has two valid elements. The destination is separately allocated.
        while i + 1 < a.len() {
            unsafe {
                let x = _mm_loadu_pd(a.as_ptr().add(i));
                let y = _mm_loadu_pd(b.as_ptr().add(i));
                let z = match op {
                    "+" => _mm_add_pd(x, y),
                    "-" => _mm_sub_pd(x, y),
                    "*" => _mm_mul_pd(x, y),
                    "/" => _mm_div_pd(x, y),
                    _ => unreachable!(),
                };
                _mm_storeu_pd(out.as_mut_ptr().add(i), z);
            }
            i += 2;
        }
    }
    while i < a.len() {
        out[i] = operation(op, a[i], b[i]);
        i += 1;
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
    let values = parts
        .iter()
        .map(|part| match part {
            V::Data(x) => x.values[0],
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
    fn element(&self, i: usize) -> V {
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
                "SHK-B001",
                span,
                "GPU tensor operations require F32 or F64 (F64 requires SHADER_F64)",
            ));
        }
        let width = if rows {
            *shape.last().unwrap()
        } else {
            self.values.len()
        };
        let v = tensor::compute(
            *dtype,
            op,
            &self.values,
            rhs.map_or(&[], |b| &b.values[..]),
            width,
        )
        .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
        let nodes = ad::layer(op, self, rhs, &v, width);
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

    fn complex_binary(&self, op: &str, other: &Data, span: Span) -> Fallible<V> {
        let spec = if matches!(op, "+" | "-") {
            self.spec.clone()
        } else {
            self.spec
                .product(op, &other.spec)
                .ok_or_else(|| error(span, "unit overflow"))?
        };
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
                let kernel = match op {
                    "+" => Kernel::Add,
                    "-" => Kernel::Sub,
                    "*" => Kernel::Mul,
                    "/" => Kernel::Div,
                    _ => unreachable!("checked tensor operation"),
                };
                self.kernel(kernel, Some(b), false, span)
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
            let (re, im) = (self.values[0], self.values[1]);
            let part = match op {
                "real" => re,
                "imag" => im,
                "abs" => re.hypot(im),
                "arg" => return Ok(float(im.atan2(re))),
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
            "data" => V::array((0..v.len()).map(|i| self.element(i)).collect(), s)?,
            "stop_gradient" => data(self.spec.clone(), v.clone()),
            "add_bias" => {
                let V::Data(b) = &args[0] else { unreachable!() };
                elements(
                    self.spec.clone(),
                    (0..v.len())
                        .map(|i| ad::binary("+", &self.element(i), &b.element(i % shape[1]))),
                )
            }
            "relu" => return self.kernel(Kernel::Relu, None, false, s),
            "tanh" => return self.kernel(Kernel::Tanh, None, false, s),
            "exp" => return self.kernel(Kernel::Exp, None, false, s),
            "sqrt" => return self.kernel(Kernel::Sqrt, None, false, s),
            "softmax" => return self.kernel(Kernel::Softmax, None, true, s),
            "sum" | "row_sum" => return self.kernel(Kernel::Sum, None, op == "row_sum", s),
            "mean" | "row_mean" => return self.kernel(Kernel::Mean, None, op == "row_mean", s),
            "max" | "row_max" => return self.kernel(Kernel::Max, None, op == "row_max", s),
            "shape" => V::array(
                shape
                    .iter()
                    .map(|n| V::Lit(Literal::Int(*n as i64)))
                    .collect(),
                s,
            )?,
            "to_csv" => text(
                v.chunks(shape[1])
                    .map(|row| row.iter().map(f64::to_string).collect::<Vec<_>>().join(","))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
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
                        "SHK-B001",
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
    let mut width = 2;
    while width <= n {
        let half = width / 2;
        for j in 0..half {
            let (sin, cos) = if j == 0 {
                (0.0, 1.0)
            } else if 4 * j == width {
                (sign, 0.0)
            } else {
                (sign * std::f64::consts::TAU * j as f64 / width as f64).sin_cos()
            };
            for pair in xs.chunks_exact_mut(width) {
                let (a, b) = pair[j];
                let (c, d) = pair[j + half];
                let (a, b, c, d) = (a * scale, b * scale, c * scale, d * scale);
                let (re, im) = (cos * c - sin * d, sin * c + cos * d);
                pair[j] = (a + re, b + im);
                pair[j + half] = (a - re, b - im);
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
        let (s, c) = (sign * std::f64::consts::PI * phase as f64 / n as f64).sin_cos();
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

pub(crate) fn window(xs: &[V], kind: &str, span: Span) -> Fallible<V> {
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
    let mut values = Vec::with_capacity(n);
    for (k, x) in xs.iter().enumerate() {
        let phase = std::f64::consts::TAU * k as f64 / n as f64;
        let weight = if n == 1 {
            1.
        } else {
            (a - b * phase.cos() + c * (2. * phase).cos()).clamp(0., 1.)
        };
        let value = match x {
            V::Lit(Literal::Narrow(dt, v)) => {
                if !v.is_finite() {
                    return bad("non-finite window input");
                }
                V::Lit(Literal::Narrow(*dt, dt.round(v * weight)))
            }
            V::Data(d) => {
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

pub(crate) fn fourier(xs: &[V], op: &str, span: Span) -> Fallible<V> {
    let inverse = op == "ifft";
    let bad = |msg: &str| V::variant("Err", vec![text(msg.into())], span);
    if !(1..=65536).contains(&xs.len()) {
        return bad("FFT length must be from 1 to 65536");
    }
    let unit = match &xs[0] {
        V::Lit(Literal::Narrow(..) | Literal::Float(_)) | V::Tracked(..) => None,
        V::Data(d) => match d.spec {
            Numeric::Complex(dim) => dim,
            Numeric::Quantity(dim) => Some(dim),
            _ => unreachable!("checked FFT input"),
        },
        _ => unreachable!("checked FFT input"),
    };
    let mut buffer = Vec::with_capacity(xs.len());
    for v in xs {
        let (re, im) = match v {
            V::Data(d) => (d.values[0], d.values.get(1).copied().unwrap_or(0.0)),
            V::Lit(Literal::Narrow(_, v)) => (*v, 0.),
            _ => (scalar(v), 0.0),
        };
        if !re.is_finite() || !im.is_finite() {
            return bad("non-finite FFT input");
        }
        buffer.push((re, im));
    }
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
    let output = buffer
        .into_iter()
        .map(|(a, b)| data(Numeric::Complex(unit), vec![a, b]))
        .collect();
    V::variant("Ok", vec![V::array(output, span)?], span)
}
