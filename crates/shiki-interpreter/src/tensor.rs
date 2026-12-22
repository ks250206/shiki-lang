//! Kernels shared by tensor evaluation, pullbacks, and directional derivatives.
//! A row is a contiguous slice of width elements. Whole reductions use one row.
use shiki_syntax::Dtype;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kernel {
    Add,
    Sub,
    Mul,
    Div,
    Relu,
    Tanh,
    Exp,
    Log,
    Sqrt,
    Sum,
    Mean,
    Max,
    Softmax,
    ReluSlope,
    TanhSlope,
    SqrtSlope,
    MaxWeight,
    SoftmaxGrad,
}
use Kernel::*;

impl Kernel {
    pub fn reduction(self) -> bool {
        matches!(self, Sum | Mean | Max)
    }
    pub fn rows(self) -> bool {
        self.reduction() || matches!(self, Softmax | MaxWeight | SoftmaxGrad)
    }
    pub fn binary(self) -> bool {
        matches!(self, Add | Sub | Mul | Div | SoftmaxGrad)
    }
}

// Binary operations also accept one right-hand multiplier per row, used by
// reduction pullbacks. This does not introduce implicit guest broadcasting.
pub(super) fn compute(
    dtype: Dtype,
    op: Kernel,
    a: &[f64],
    b: &[f64],
    width: usize,
) -> Result<Vec<f64>, &'static str> {
    #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
    if crate::gpu::active() {
        check(op, a, b, width)?;
        return crate::gpu::compute(dtype, op, a, b, width)
            .map_err(|_| "GPU tensor operation failed");
    }
    let _ = dtype;
    host(op, a, b, width)
}

fn check(op: Kernel, a: &[f64], b: &[f64], width: usize) -> Result<(), &'static str> {
    if width == 0
        || a.is_empty()
        || !a.len().is_multiple_of(width)
        || (op.binary() && b.len() != a.len() && !(op == Mul && b.len() == a.len() / width))
        || (!op.binary() && !b.is_empty())
    {
        return Err("invalid tensor kernel dimensions");
    }
    Ok(())
}

/// `compute` in F64 on the host, whether or not a GPU is active.
pub(super) fn host(
    op: Kernel,
    a: &[f64],
    b: &[f64],
    width: usize,
) -> Result<Vec<f64>, &'static str> {
    check(op, a, b, width)?;
    if op.binary() && op != SoftmaxGrad && a.len() == b.len() {
        return Ok(crate::science::cpu(
            match op {
                Add => "+",
                Sub => "-",
                Mul => "*",
                Div => "/",
                _ => unreachable!(),
            },
            a,
            b,
        ));
    }
    if !op.rows() {
        return Ok(a
            .iter()
            .enumerate()
            .map(|(i, &x)| match op {
                Mul => x * b[i / width],
                Relu if x <= 0. => 0.,
                Relu => x,
                Tanh => crate::fmath::tanh(x),
                Exp => crate::fmath::exp(x),
                Log => crate::fmath::log(x),
                Sqrt => x.sqrt(),
                ReluSlope => {
                    if x > 0. {
                        1.
                    } else {
                        0.
                    }
                }
                TanhSlope => {
                    let t = crate::fmath::exp(-2. * x.abs());
                    4. * t / ((1. + t) * (1. + t))
                }
                SqrtSlope => 0.5 / x,
                _ => unreachable!(),
            })
            .collect());
    }
    let mut out = Vec::with_capacity(if op.reduction() {
        a.len() / width
    } else {
        a.len()
    });
    for (row, x) in a.chunks_exact(width).enumerate() {
        match op {
            Sum | Mean => {
                let sum = x.iter().sum::<f64>();
                out.push(if op == Mean { sum / width as f64 } else { sum });
            }
            SoftmaxGrad => {
                let g = &b[row * width..(row + 1) * width];
                let dot: f64 = x.iter().zip(g).map(|(p, v)| p * v).sum();
                out.extend(x.iter().zip(g).map(|(p, v)| p * (v - dot)));
            }
            _ => {
                // Match JS and WASI: skip NaNs and choose the last equal value, including signed zeros.
                let max = x
                    .iter()
                    .copied()
                    .fold(f64::NEG_INFINITY, |a, b| if b >= a { b } else { a });
                match op {
                    Max => out.push(max),
                    MaxWeight => {
                        let n = x.iter().filter(|&&v| v == max).count();
                        out.extend(x.iter().map(|&v| if v == max { 1. / n as f64 } else { 0. }));
                    }
                    Softmax => {
                        let start = out.len();
                        out.extend(x.iter().map(|v| crate::fmath::exp(v - max)));
                        let sum: f64 = out[start..].iter().sum();
                        for v in &mut out[start..] {
                            *v /= sum;
                        }
                    }
                    _ => unreachable!(),
                }
            }
        }
    }
    Ok(out)
}
