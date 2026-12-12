//! Shared scientific runtime. F32 tensors round on construction and after
//! each operation. Shape, unit and precision survive copies and printing.
use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Dtype, Fallible, Literal, Numeric, Span};
use std::sync::Arc;

#[derive(PartialEq)]
pub struct Data {
    pub spec: Numeric,
    pub values: Vec<f64>,
}

fn round(dtype: Dtype, x: f64) -> f64 {
    if dtype == Dtype::F32 {
        (x as f32).into()
    } else {
        x
    }
}
fn data(spec: Numeric, mut values: Vec<f64>) -> V {
    if let Numeric::Tensor(Dtype::F32, _) = &spec {
        for x in &mut values {
            *x = round(Dtype::F32, *x);
        }
    }
    V::Data(Arc::new(Data { spec, values }))
}
fn float(x: f64) -> V {
    V::Lit(Literal::Float(x))
}
fn text(s: String) -> V {
    V::Lit(Literal::String(s))
}
fn scalar(x: &V) -> f64 {
    let V::Lit(Literal::Float(v)) = x else {
        unreachable!()
    };
    *v
}
fn error(span: Span, msg: &str) -> Diagnostic {
    Diagnostic::new("SHK-R008", span, msg)
}

pub fn construct(spec: Numeric, input: V, csv: bool, s: Span) -> Fallible<V> {
    match &spec {
        Numeric::Quantity(_) => Ok(data(spec, vec![scalar(&input)])),
        Numeric::Tensor(_, shape) if csv => {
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
                    if !x.is_finite()
                        || matches!(&spec, Numeric::Tensor(Dtype::F32, _))
                            && !(x as f32).is_finite()
                    {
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
            Ok(data(spec, xs.iter().map(scalar).collect()))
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

impl Data {
    pub fn binary(&self, op: &str, b: &Data, span: Span) -> Fallible<V> {
        match (&self.spec, &b.spec) {
            (Numeric::Quantity(a), Numeric::Quantity(rhs)) => {
                let unit = if op == "+" || op == "-" {
                    *a
                } else {
                    a.combine(op, *rhs)
                        .ok_or_else(|| error(span, "unit overflow"))?
                };
                Ok(data(
                    Numeric::Quantity(unit),
                    vec![operation(op, self.values[0], b.values[0])],
                ))
            }
            (Numeric::Tensor(..), Numeric::Tensor(..)) if self.spec == b.spec => {
                #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                if crate::gpu::active() {
                    if !matches!(self.spec, Numeric::Tensor(Dtype::F32, _)) || op == "/" {
                        return Err(Diagnostic::new(
                            "SHK-B001",
                            span,
                            "GPU supports F32 tensor +, - and *",
                        ));
                    }
                    let v = crate::gpu::compute(op, &self.values, &b.values)
                        .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
                    return Ok(data(self.spec.clone(), v));
                }
                Ok(data(self.spec.clone(), cpu(op, &self.values, &b.values)))
            }
            _ => Err(error(span, "incompatible scientific values")),
        }
    }
    pub fn method(&self, op: &str, args: &[V], s: Span) -> Fallible<V> {
        let Numeric::Tensor(dt, shape) = &self.spec else {
            return Ok(float(self.values[0]));
        };
        let v = &self.values;
        Ok(match op {
            "data" => V::array(v.iter().copied().map(float).collect(), s)?,
            "shape" => V::array(
                shape
                    .iter()
                    .map(|n| V::Lit(Literal::Int(*n as i64)))
                    .collect(),
                s,
            )?,
            "sum" | "mean" => {
                let sum = v.iter().sum::<f64>();
                float(if op == "mean" {
                    sum / v.len() as f64
                } else {
                    sum
                })
            }
            "to_csv" => text(
                v.chunks(shape[1])
                    .map(|row| row.iter().map(f64::to_string).collect::<Vec<_>>().join(","))
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            "transpose" => {
                let (m, n) = (shape[0], shape[1]);
                let mut out = vec![0.; v.len()];
                for i in 0..m {
                    for j in 0..n {
                        out[j * m + i] = v[i * n + j];
                    }
                }
                data(Numeric::Tensor(*dt, vec![n, m]), out)
            }
            "matmul" => {
                #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
                if crate::gpu::active() {
                    return Err(Diagnostic::new("SHK-B001", s, "matmul requires CPU"));
                }
                let V::Data(rhs) = &args[0] else {
                    unreachable!()
                };
                let Numeric::Tensor(_, right) = &rhs.spec else {
                    unreachable!()
                };
                let (m, k, n) = (shape[0], shape[1], right[1]);
                let mut out = vec![0.; m * n];
                for i in 0..m {
                    for t in 0..k {
                        for j in 0..n {
                            // Accumulate products in F64, round once to the output dtype.
                            out[i * n + j] += v[i * k + t] * rhs.values[t * n + j];
                        }
                    }
                }
                data(Numeric::Tensor(*dt, vec![m, n]), out)
            }
            _ => unreachable!("checked scientific method"),
        })
    }
}
