//! ADR 0338. Closed scientific signatures. No source or callback names cross
//! the device boundary. The shape is carried by the SSA type, never by a handle.
use super::{Adt, Effects, IrTy as T, Shape, intrinsic::Intrinsic as N};
use shiki_syntax::{Dtype, Numeric, Span, TUPLE};

pub(crate) fn spec(t: &T) -> Option<Numeric> {
    let T::Tensor(d, dims) = t else { return None };
    let dtype = match d.as_str() {
        "F32" => Dtype::F32,
        "F64" => Dtype::F64,
        "F16" => Dtype::F16,
        "BF16" => Dtype::BF16,
        _ => return None,
    };
    Numeric::tensor(dtype, dims.clone(), Span::default()).ok()
}

// Check declaration layouts too. A name alone is insufficient evidence for
// unpacking a runtime Result or tuple from an untrusted binary Core request.
fn tuple<'a>(adts: &[Adt], ty: &'a T) -> Option<&'a [T]> {
    let T::Adt(id, args) = ty else { return None };
    let a = adts.get(id.0)?;
    let Shape::Record(fs) = &a.shape else {
        return None;
    };
    (a.item.name == TUPLE
        && fs.len() == args.len()
        && fs
            .iter()
            .enumerate()
            .all(|(k, f)| f.ty == T::Param(super::TypeParamId(k)) && f.item.name == k.to_string()))
    .then_some(args)
}

pub(crate) fn result<'a>(adts: &[Adt], ty: &'a T) -> Option<&'a T> {
    let T::Adt(id, args) = ty else { return None };
    let a = adts.get(id.0)?;
    let Shape::Enum(vs) = &a.shape else {
        return None;
    };
    let [ok, T::String] = args.as_slice() else {
        return None;
    };
    (a.item.name == "Result"
        && vs.len() == 2
        && vs.iter().enumerate().all(|(k, (n, fs))| {
            n.name == ["Ok", "Err"][k]
                && fs.len() == 1
                && fs[0].ty == T::Param(super::TypeParamId(k))
        }))
    .then_some(ok)
}

fn matches_standard(adts: &[Adt], t: &T, want: &crate::Ty) -> bool {
    use crate::Ty;
    match (t, want) {
        (T::Int, Ty::Int)
        | (T::Bool, Ty::Bool)
        | (T::String, Ty::String)
        | (T::F64, Ty::F64)
        | (T::Unit, Ty::Unit) => true,
        (T::Array(a), Ty::Array(b)) => matches_standard(adts, a, b),
        (_, Ty::Named(n, ts)) if n == TUPLE => tuple(adts, t).is_some_and(|args| {
            args.len() == ts.len()
                && args
                    .iter()
                    .zip(ts)
                    .all(|(a, b)| matches_standard(adts, a, b))
        }),
        _ => false,
    }
}

fn differentiable(adts: &[Adt], t: &T, seen: &mut Vec<super::AdtId>) -> bool {
    match t {
        T::F64 | T::Tensor(..) => true,
        T::Array(a) => **a == T::F64,
        T::Adt(id, args) if !seen.contains(id) => {
            let Some(Adt {
                shape: Shape::Record(fs),
                params,
                ..
            }) = adts.get(id.0)
            else {
                return false;
            };
            if params.len() != args.len() {
                return false;
            }
            seen.push(*id);
            let ok = fs
                .iter()
                .all(|f| differentiable(adts, &super::subst(&f.ty, args), seen));
            seen.pop();
            ok
        }
        _ => false,
    }
}

pub(super) fn valid(adts: &[Adt], op: N, args: &[&T], out: &T) -> bool {
    if args.len() != op.arity() {
        return false;
    }
    let array = |t| T::Array(Box::new(t));
    let tensor = |t: &T| matches!(t, T::Tensor(..));
    let callback = |t: &T| T::Function(vec![t.clone()], Box::new(T::F64), Effects::default());
    let res = result(adts, out);
    use N::*;
    match op {
        TensorMatmulBias | TensorMatmulBiasRelu | TensorMatmulBiasTanh => {
            valid(adts, TensorMatmul, &args[..2], out)
                && valid(adts, TensorAddBias, &[out, args[2]], out)
        }
        TensorAddRelu | TensorAddTanh | TensorMulAdd | TensorMulAddRelu => {
            tensor(out) && args.iter().all(|t| *t == out)
        }
        TensorZeros | TensorOnes => tensor(out),
        TensorFromArray => tensor(out) && *args[0] == array(T::F64),
        TensorFilled => tensor(out) && *args[0] == T::F64,
        TensorAdd | TensorSub | TensorMul | TensorDiv => {
            tensor(out)
                && args.contains(&out)
                && (args[0] == out || matches!(op, TensorAdd | TensorMul))
                && args.iter().all(|t| *t == out || **t == T::F64)
        }
        TensorNeg | TensorRelu | TensorTanh | TensorExp | TensorLog | TensorSqrt
        | TensorSoftmax | TensorStopGradient => tensor(out) && args[0] == out,
        TensorMap => tensor(out) && args[0] == out && *args[1] == callback(&T::F64),
        TensorShape => tensor(args[0]) && *out == array(T::Int),
        TensorData => tensor(args[0]) && *out == array(T::F64),
        TensorItem => {
            matches!(args[0],T::Tensor(_,dims) if dims.iter().all(|v|*v==1)) && *out == T::F64
        }
        TensorSum | TensorMean | TensorMax => tensor(args[0]) && *out == T::F64,
        TensorReshape => {
            matches!((args[0],out),(T::Tensor(d,x),T::Tensor(e,y)) if d==e && spec(out).is_some() && spec(args[0]).is_some() && x.iter().product::<usize>()==y.iter().product::<usize>())
        }
        TensorRowSum | TensorRowMean | TensorRowMax | TensorTranspose | TensorAddBias
        | TensorMatmul | TensorSolve | TensorLeastSquares => {
            let T::Tensor(d, x) = args[0] else {
                return false;
            };
            let [m, k] = x.as_slice() else { return false };
            let ty = |axes| T::Tensor(d.clone(), axes);
            match op {
                TensorRowSum | TensorRowMean | TensorRowMax => *out == ty(vec![*m]),
                TensorTranspose => *out == ty(vec![*k, *m]),
                TensorAddBias => *args[1] == ty(vec![*k]) && out == args[0],
                _ => {
                    let T::Tensor(e, y) = args[1] else {
                        return false;
                    };
                    if d != e {
                        return false;
                    }
                    if op == TensorMatmul {
                        return matches!(y.as_slice(),[r,n] if r==k && *out==ty(vec![*m,*n]));
                    }
                    let mut axes = y.clone();
                    if !(1..=2).contains(&axes.len())
                        || axes[0] != *m
                        || m < k
                        || op == TensorSolve && m != k
                    {
                        return false;
                    }
                    axes[0] = *k;
                    res == Some(&ty(axes))
                }
            }
        }
        AdGrad | AdValueAndGrad | AdHvp | AdSecondDerivative => {
            let t = args[0];
            differentiable(adts, t, &mut vec![])
                && *args[1] == callback(t)
                && (op != AdHvp || args[2] == t)
                && (op != AdSecondDerivative || *t == T::F64)
                && if op == AdValueAndGrad {
                    res.and_then(|r| tuple(adts, r))
                        .is_some_and(|ts| matches!(ts,[T::F64,b] if b==t))
                } else {
                    res == Some(t)
                }
        }
        JsonEncode => res == Some(&T::String) && codec_shape(adts, args[0]).is_some(),
        JsonDecode => *args[0] == T::String && res.and_then(|r| codec_shape(adts, r)).is_some(),
        _ => crate::standard::signature(op.name()).is_some_and(|(ps, r)| {
            ps.len() == args.len()
                && args
                    .iter()
                    .zip(ps)
                    .all(|(a, b)| matches_standard(adts, a, &b))
                && res.is_some_and(|t| matches_standard(adts, t, &r))
        }),
    }
}

// Checkpoint schemas have plain records, arrays and externally tagged variants.
pub(crate) fn codec_shape(adts: &[Adt], t: &T) -> Option<crate::codec::Shape> {
    fn build(
        adts: &[Adt],
        t: &T,
        remaining: &mut usize,
        depth: usize,
    ) -> Option<crate::codec::Shape> {
        use crate::codec::Shape as S;
        if depth > 64 {
            return None;
        }
        *remaining = remaining.checked_sub(1)?;
        let mut child = |t: &T| build(adts, t, remaining, depth + 1);
        Some(match t {
            T::Int => S::Int,
            T::Bool => S::Bool,
            T::F64 => S::Float,
            T::String => S::Text,
            T::Array(e) => S::Array(Box::new(child(e)?)),
            T::Adt(id, args) if args.is_empty() => {
                let a = adts.get(id.0)?;
                let n = a.item.name.clone();
                match &a.shape {
                    Shape::Record(fs) => S::Record(
                        n,
                        fs.iter()
                            .map(|f| Some((f.item.name.clone(), child(&f.ty)?)))
                            .collect::<Option<_>>()?,
                        Default::default(),
                    ),
                    Shape::Enum(vs) => S::Variants(
                        n,
                        vs.iter()
                            .map(|(k, fs)| {
                                Some((
                                    k.name.clone(),
                                    fs.iter().map(|f| child(&f.ty)).collect::<Option<_>>()?,
                                ))
                            })
                            .collect::<Option<_>>()?,
                        Default::default(),
                    ),
                }
            }
            _ => return None,
        })
    }
    build(adts, t, &mut 4096, 0)
}

/// The science probe takes the same verified path as user code. Synthetic
/// literals keep device buffers and host handles outside the Core ABI.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn sample(op: N, a: &[f64], b: &[f64]) -> Result<Vec<f64>, String> {
    use super::{
        FnId, Literal, ModuleId, Named, Program, Signature,
        core::{Exit, Function, Op},
    };
    let span = Span::default();
    let item = Named {
        name: "science".into(),
        span,
    };
    let tensor = T::Tensor("F32".into(), vec![a.len()]);
    let mut f = Function::new(Signature {
        module: ModuleId(0),
        item: item.clone(),
        params: vec![],
        result: tensor.clone(),
        effects: Effects::default(),
    });
    let block = f.block(span, []);
    let args = [a, b]
        .into_iter()
        .map(|input| {
            let items = input
                .iter()
                .map(|v| f.emit(block, span, T::F64, Op::Literal(Literal::F64(v.to_bits()))))
                .collect();
            let xs = f.emit(block, span, T::Array(Box::new(T::F64)), Op::Array(items));
            f.emit(
                block,
                span,
                tensor.clone(),
                Op::Intrinsic(N::TensorFromArray, vec![xs]),
            )
        })
        .collect();
    let output = f.emit(block, span, tensor, Op::Intrinsic(op, args));
    f.finish(block, span, Exit::Return(output));
    let program = Program {
        source_file_count: 1,
        modules: vec![item],
        traits: vec![],
        operations: vec![],
        adts: vec![],
        functions: vec![f],
        groups: vec![],
    };
    let core = super::verify(&program).map_err(|e| format!("invalid science kernel: {e:?}"))?;
    let exe = super::compile(&core).map_err(|e| e.to_string())?;
    let value = exe
        .run(FnId(0), &[], &mut |_, _| Ok(()))
        .map_err(|d| d.message)?;
    match value {
        crate::value::Value::Data(data) => Ok(data.values.to_vec()),
        _ => Err("invalid kernel output".into()),
    }
}
