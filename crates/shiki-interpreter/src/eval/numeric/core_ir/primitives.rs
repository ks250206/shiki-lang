//! The Core VM retains tracked floats in value slots, including across
//! closure captures and arrays. Only closed kernel names reach the runtime.
use super::{Intrinsic as N, IrTy, Shape, Value as V, scientific};
use crate::{autodiff as ad, science};
use shiki_syntax::{Diagnostic, Fallible, Literal as L, Span};

pub(super) fn supported(op: N) -> bool {
    use N::*;
    !matches!(
        op,
        ProviderCall
            | ExactBinary
            | CryptoExec
            | CryptoBytes
            | CryptoError
            | RegexExec
            | RegexStr
            | RegexInt
            | JsonParse
            | JsonError
            | JsonNextTag
            | JsonNextInt
            | JsonNextF64
            | JsonNextStr
    ) && (!cfg!(target_family = "wasm") || !matches!(op, JsonEncode | JsonDecode))
}

/// Text of a capture, until it is longer than `Console.collect` accepts.
struct Short(String);

impl std::fmt::Write for Short {
    fn write_str(&mut self, part: &str) -> std::fmt::Result {
        self.0.push_str(part);
        if self.0.len() > 65536 {
            return Err(std::fmt::Error);
        }
        Ok(())
    }
}

pub(super) fn run(
    op: N,
    args: &[V],
    ty: &IrTy,
    shapes: &[Shape],
    codec: Option<&crate::codec::Shape>,
    span: Span,
    mut apply: impl FnMut(usize, V) -> Fallible<V>,
) -> Fallible<V> {
    use N::*;
    let float = |x| V::Lit(L::Float(x));
    let int = |x| V::Lit(L::Int(x));
    let boolean = |x| V::Lit(L::Bool(x));
    let text = |x: String| V::Lit(L::String(x.into()));
    let bad = || Diagnostic::new("SHK-R008", span, "invalid Core primitive argument");
    let name = op.name();
    if op == DenseExchange {
        let V::Array(crate::array::Buffer::Bytes(packet), _) = &args[0] else {
            return Err(bad());
        };
        let reply = crate::standard::provider_packet(packet.bytes());
        return Ok(crate::bytes::dense(reply));
    }
    if name.starts_with("dense.") {
        return crate::bytes::run(name, args, span);
    }
    let member = name.split_once('.').unwrap().1;
    if matches!(
        op,
        TensorZeros | TensorOnes | TensorFilled | TensorFromArray | TensorReshape
    ) {
        let spec = scientific::spec(ty).ok_or_else(bad)?;
        let shiki_syntax::Numeric::Tensor(_, ref dims) = spec else {
            return Err(bad());
        };
        let input = match op {
            TensorFromArray => args[0].clone(),
            TensorReshape => {
                let V::Data(d) = &args[0] else {
                    return Err(bad());
                };
                return Ok(d.reshape(spec));
            }
            _ => {
                let v = match op {
                    TensorZeros => float(0.),
                    TensorOnes => float(1.),
                    _ => args[0].clone(),
                };
                V::array(vec![v; dims.iter().product()], span)?
            }
        };
        return science::construct(spec, input, false, span);
    }
    let a = &args[0];
    let x = || match a {
        V::Lit(L::Narrow(_, x)) => *x,
        _ => a.float().unwrap(),
    };
    let s = || crate::operations::text_arg(args);
    let c = || {
        if let V::Lit(L::Char(ch)) = a {
            *ch
        } else {
            unreachable!()
        }
    };
    // A scalar beside a tensor stays F64 and only the result rounds (ADR
    // 0145), whether or not either side is on the tape: differentiation must
    // not change the primal value. Expand the broadcast once and use the
    // tensor kernel and its adjoint, on the host even while a GPU is active.
    // That pullback adds the lanes of a repeated scalar in ascending order,
    // which one tape entry per lane would reverse. Other numeric types keep
    // an untracked scalar as it is.
    let binary = |symbol| match (a, &args[1]) {
        (V::Data(d), k) if let Some(k) = d.broadcast(k) => Ok(d.host_binary(symbol, &k)),
        (k, V::Data(d)) if let Some(k) = d.broadcast(k) => Ok(k.host_binary(symbol, d)),
        (V::Data(d), V::Lit(L::Float(_))) | (V::Lit(L::Float(_)), V::Data(d))
            if d.nodes.is_none() =>
        {
            a.clone().binary(symbol, args[1].clone(), span)
        }
        (V::Data(d), v) if v.float().is_some() => a.clone().binary(
            symbol,
            d.with_elements(vec![v.clone(); d.values.len()]),
            span,
        ),
        (v, V::Data(d)) if v.float().is_some() => d
            .with_elements(vec![v.clone(); d.values.len()])
            .binary(symbol, args[1].clone(), span),
        _ => a.clone().binary(symbol, args[1].clone(), span),
    };
    let _ = codec;
    Ok(match op {
        AdGrad | AdValueAndGrad | AdHvp | AdSecondDerivative => {
            return ad::differentiate_with(a, &args[1..], member, span, |point| {
                apply(args[1].integer() as usize, point)
            });
        }
        TensorMatmulBias | TensorMatmulBiasRelu | TensorMatmulBiasTanh | TensorAddRelu
        | TensorAddTanh | TensorMulAdd | TensorMulAddRelu => {
            let V::Data(left) = a else { return Err(bad()) };
            let dense = matches!(
                op,
                TensorMatmulBias | TensorMatmulBiasRelu | TensorMatmulBiasTanh
            );
            let activation = match op {
                TensorMatmulBiasRelu | TensorAddRelu | TensorMulAddRelu => Some("relu"),
                TensorMatmulBiasTanh | TensorAddTanh => Some("tanh"),
                _ => None,
            };
            #[cfg(all(feature = "gpu", not(target_family = "wasm")))]
            if crate::gpu::active() {
                use crate::wgsl::Shader;
                let data = args
                    .iter()
                    .map(|v| match v {
                        V::Data(d) => Ok(d.as_ref()),
                        _ => Err(bad()),
                    })
                    .collect::<Fallible<Vec<_>>>()?;
                let spec = scientific::spec(ty).ok_or_else(bad)?;
                let shiki_syntax::Numeric::Tensor(dtype, ref output) = spec else {
                    return Err(bad());
                };
                let vars = data.iter().map(|d| &d.values).collect::<Vec<_>>();
                let tracked = data.iter().any(|d| d.nodes.is_some());
                if dense {
                    let shiki_syntax::Numeric::Tensor(_, ref shape) = left.spec else {
                        return Err(bad());
                    };
                    let dims = [shape[0], shape[1], output[1]];
                    // A reverse or directional tape observes the preactivation
                    // (including nonfinite values). Keep that boundary intact.
                    let shader = match activation {
                        Some("relu") if !tracked => Shader::MatmulBiasRelu,
                        Some("tanh") if !tracked => Shader::MatmulBiasTanh,
                        _ => Shader::MatmulBias,
                    };
                    let values = crate::gpu::run(dtype, shader, &vars, &dims)
                        .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
                    if !tracked {
                        return Ok(science::Data::resident(spec, values));
                    }
                    let product = ad::product(left, data[1], dims);
                    let nodes = ad::bias_nodes(product.as_deref(), data[2], &values);
                    let z = science::Data {
                        spec,
                        values,
                        nodes,
                    };
                    return match activation {
                        Some(name) => z.method(name, &[], span),
                        None => Ok(V::Data(std::sync::Arc::new(z))),
                    };
                }
                if !tracked {
                    let shader = match op {
                        TensorAddRelu => Shader::AddRelu,
                        TensorAddTanh => Shader::AddTanh,
                        TensorMulAdd => Shader::MulAdd,
                        _ => Shader::MulAddRelu,
                    };
                    let values = crate::gpu::run(dtype, shader, &vars, &[])
                        .map_err(|e| Diagnostic::new("SHK-B002", span, e))?;
                    return Ok(science::Data::resident(spec, values));
                }
            }
            // Exact component semantics for CPU execution and tracked
            // elementwise intermediates saved by the AD tape.
            let sum = if dense {
                let V::Data(z) = left.method("matmul", &args[1..2], span)? else {
                    return Err(bad());
                };
                z.method("add_bias", &args[2..], span)?
            } else if args.len() == 3 {
                binary("*")?.binary("+", args[2].clone(), span)?
            } else {
                binary("+")?
            };
            if let Some(name) = activation {
                let V::Data(z) = sum else { return Err(bad()) };
                z.method(name, &[], span)?
            } else {
                sum
            }
        }
        F64Add | F64Sub | F64Mul | F64Div | F64Rem if matches!(a, V::Lit(L::Narrow(..))) => {
            let V::Lit(L::Narrow(_, y)) = args[1] else {
                return Err(bad());
            };
            float(match op {
                F64Add => x() + y,
                F64Sub => x() - y,
                F64Mul => x() * y,
                F64Div => x() / y,
                _ => x() % y,
            })
        }
        TensorAdd | F64Add => binary("+")?,
        TensorSub | F64Sub => binary("-")?,
        TensorMul | F64Mul => binary("*")?,
        TensorDiv | F64Div => binary("/")?,
        F64Rem => binary("%")?,
        TensorNeg => {
            let V::Data(d) = a else { return Err(bad()) };
            a.clone()
                .binary("*", d.with_elements(vec![float(-1.); d.values.len()]), span)?
        }
        F64Neg => a.clone().unary("-", span)?,
        _ if name.starts_with("tensor.") => {
            let V::Data(d) = a else { return Err(bad()) };
            match op {
                TensorItem if d.values.len() == 1 => d.element(0),
                TensorItem => return Err(bad()),
                TensorMap => {
                    let mut items = Vec::with_capacity(d.values.len());
                    for i in 0..d.values.len() {
                        let v = d.element(i);
                        items.push(apply(args[1].integer() as usize, v)?);
                    }
                    d.with_elements(items)
                }
                _ => d.method(member, &args[1..], span)?,
            }
        }
        #[cfg(not(target_family = "wasm"))]
        JsonEncode | JsonDecode => {
            return codec
                .ok_or_else(bad)?
                .run_args(&mut crate::codec::NoVm, name, args, span);
        }
        _ if op.scientific() => return crate::standard::call(name, args, span).ok_or_else(bad)?,
        JsonQuoteString => {
            let mut quoted = String::new();
            // The prelude maps an empty result to the codec's size error.
            if crate::codec::quote(s(), &mut quoted).is_err() {
                quoted.clear();
            }
            text(quoted)
        }
        EnumOrdinal => {
            let (IrTy::Adt(id, _), V::Variant(tag, _, _)) = (ty, a) else {
                return Err(bad());
            };
            let Shape::Enum(variants) = &shapes[id.0] else {
                return Err(bad());
            };
            int(variants
                .iter()
                .position(|(name, _)| name.name == tag.as_str())
                .ok_or_else(bad)? as i64)
        }
        // Value equality handles the prelude's AVL collections at every
        // nesting level, including calls from patterns and contains_value.
        ValueEq => boolean(a == &args[1]),
        ValueCmp => int(declared_order(shapes, ty, &[], a, &args[1]) as i64),
        ValueKey => int(crate::hooks::structural(a, &args[1]) as i64),
        ValueText => text(a.to_string()),
        ConsoleText if args[1].integer() == 2 => {
            let mut short = Short(String::new());
            // An error only ends the rendering.
            let _ = std::fmt::Write::write_fmt(&mut short, format_args!("{a}"));
            text(short.0)
        }
        ConsoleText => text(a.to_string()),
        ValueNests => boolean(a.shallow_depth() < crate::value::VALUE_DEPTH_LIMIT),
        TrapText => {
            let (code, message) = s().split_once(' ').unwrap_or(("SHK-R001", s()));
            let code = super::TRAP_CODES
                .iter()
                .copied()
                .find(|k| *k == code)
                .unwrap_or("SHK-R001");
            return Err(Diagnostic::new(code, span, message));
        }
        AdStopGradient | F64Abs | F64Exp | F64Ln | F64Sin | F64Cos | F64Tanh | F64Sqrt => {
            ad::function(member, a)
        }
        F64Floor | F64Ceil | F64Round | F64Trunc | F64Min | F64Max | F64Pow | F64Powi
        | F64Atan2 | F64Hypot | F64Tan | F64Asin | F64Acos | F64Atan | F64Log10 | F64Log2
        | F64Sinh | F64Cosh | F64Cbrt => crate::basics::number(a, x(), member, &args[1..], span)?,
        F64MulAdd => {
            let factor = |k: usize| args[k].float().ok_or_else(bad);
            float(crate::fmath::fma(x(), factor(1)?, factor(2)?))
        }
        F64IsFinite => boolean(x().is_finite()),
        F64IsNan => boolean(x().is_nan()),
        F64IsInfinite => boolean(x().is_infinite()),
        IntToF64 => float(a.integer() as f64),
        F64ToInt => int(x() as i64),
        F64Bits => {
            // The bits leave the tape, as in `to_bits` of the evaluator. A
            // provider packet of `std.science` packs its floats this way.
            if matches!(a, V::Tracked(..)) {
                ad::unsupported();
            }
            int(x().to_bits() as i64)
        }
        F64FromBits => float(f64::from_bits(a.integer() as u64)),
        F64ToF32 if *ty == IrTy::F32 => V::Lit(L::Narrow(
            shiki_syntax::Dtype::F32,
            shiki_syntax::Dtype::F32.round(x()),
        )),
        F64ToF32 => float(shiki_syntax::Dtype::F32.round(x())),
        F64ToF16 => float(shiki_syntax::Dtype::F16.round(x())),
        F64ToBF16 => float(shiki_syntax::Dtype::BF16.round(x())),
        F64Text => text(x().to_string()),
        F64ExpText => text(format!("{:e}", x())),
        IntUnsignedText => text((a.integer() as u64).to_string()),
        F64Fixed | F64ExpFixed => {
            let digits = args[1].integer() as usize;
            if digits > 1024 {
                return Err(bad());
            }
            text(if op == F64Fixed {
                format!("{:.*}", digits, x())
            } else {
                format!("{:.*e}", digits, x())
            })
        }
        F64Parse => float(s().parse().unwrap_or_default()),
        F64Parses => boolean(s().parse::<f64>().is_ok()),
        IntBitAnd => int(a.integer() & args[1].integer()),
        IntBitOr => int(a.integer() | args[1].integer()),
        IntBitXor => int(a.integer() ^ args[1].integer()),
        IntShl => int(a.integer().wrapping_shl(args[1].integer() as u32)),
        IntShr => int(a.integer().wrapping_shr(args[1].integer() as u32)),
        IntWrappingAdd => int(a.integer().wrapping_add(args[1].integer())),
        IntWrappingSub => int(a.integer().wrapping_sub(args[1].integer())),
        IntWrappingMul => int(a.integer().wrapping_mul(args[1].integer())),
        IntUmulhi => {
            int(((a.integer() as u64 as u128 * args[1].integer() as u64 as u128) >> 64) as i64)
        }
        IntUdiv => int((a.integer() as u64 / (args[1].integer() as u64).max(1)) as i64),
        IntUrem => int((a.integer() as u64 % (args[1].integer() as u64).max(1)) as i64),
        IntUshr => int((a.integer() as u64).wrapping_shr(args[1].integer() as u32) as i64),
        IntPopcnt => int(i64::from(a.integer().count_ones())),
        CharFrom => V::Lit(L::Char(
            u32::try_from(a.integer())
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(bad)?,
        )),
        CharCode => int(c() as i64),
        CharIsWhitespace => boolean(c().is_whitespace()),
        CharIsAlphabetic => boolean(c().is_alphabetic()),
        CharIsNumeric => boolean(c().is_numeric()),
        CharIsAlphanumeric => boolean(c().is_alphanumeric()),
        CharIsUppercase => boolean(c().is_uppercase()),
        CharIsLowercase => boolean(c().is_lowercase()),
        StrByte => int(*s()
            .as_bytes()
            .get(args[1].integer() as usize)
            .ok_or_else(bad)? as i64),
        StrBytes => text(
            s().get(args[1].integer() as usize..args[2].integer() as usize)
                .ok_or_else(bad)?
                .to_owned(),
        ),
        StrFromBytes => text(
            String::from_utf8(crate::standard::bytes(a).map_err(|_| bad())?).map_err(|_| bad())?,
        ),
        StrUpper => text(crate::basics::case_mapping(s(), "to_upper", span)?),
        StrLower => text(crate::basics::case_mapping(s(), "to_lower", span)?),
        _ => return Err(bad()),
    })
}

// The VM stores records by field name and variants by text tag. Core
// value.cmp instead compares fields and tags in declaration order. Follow
// the type arguments lazily, so comparing recursive generic payloads never
// constructs the (potentially exponential) fully substituted type.
fn declared_order<'a>(
    shapes: &'a [Shape],
    ty: &'a IrTy,
    bindings: &[&'a [IrTy]],
    a: &V,
    b: &V,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ty = ty;
    let mut bindings = bindings;
    while let IrTy::Param(param) = ty {
        let (args, outer) = bindings.split_last().expect("closed Core comparison");
        ty = &args[param.0];
        bindings = outer;
    }
    match (ty, a, b) {
        (IrTy::Array(elem), V::Array(xs, _), V::Array(ys, _)) => (0..xs.len().min(ys.len()))
            .map(|i| {
                crate::grow_stack(|| {
                    declared_order(shapes, elem, bindings, &xs.item(i), &ys.item(i))
                })
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| xs.len().cmp(&ys.len())),
        (IrTy::Slice(elem), V::Slice(xs, _), V::Slice(ys, _)) => (0..xs.len().min(ys.len()))
            .map(|i| {
                crate::grow_stack(|| {
                    declared_order(shapes, elem, bindings, &xs.item(i), &ys.item(i))
                })
            })
            .find(|o| o.is_ne())
            .unwrap_or_else(|| xs.len().cmp(&ys.len())),
        (IrTy::Adt(id, args), _, _) => crate::grow_stack(|| {
            let mut nested = bindings.to_vec();
            nested.push(args);
            let compare = |field: &crate::ir::Field, x: &V, y: &V| {
                declared_order(shapes, &field.ty, &nested, x, y)
            };
            let payload = |fields: &[crate::ir::Field], xs: &[V], ys: &[V]| {
                fields
                    .iter()
                    .zip(xs)
                    .zip(ys)
                    .map(|((f, x), y)| compare(f, x, y))
                    .find(|o| o.is_ne())
                    .unwrap_or(Ordering::Equal)
            };
            match (&shapes[id.0], a, b) {
                (Shape::Record(fields), V::Record(name, xs, _), V::Record(_, ys, _)) => {
                    if let Some(order) = crate::hooks::bigint_order(name, xs, ys) {
                        return order;
                    }
                    fields
                        .iter()
                        .map(|f| {
                            let key = &f.item.name;
                            compare(f, xs.get(key).unwrap(), ys.get(key).unwrap())
                        })
                        .find(|o| o.is_ne())
                        .unwrap_or(Ordering::Equal)
                }
                (Shape::Record(fields), V::Variant(_, xs, _), V::Variant(_, ys, _)) => {
                    payload(fields, xs, ys)
                }
                (Shape::Enum(variants), V::Variant(x, xs, _), V::Variant(y, ys, _)) => {
                    let rank = |tag: &str| {
                        variants
                            .iter()
                            .position(|(name, _)| name.name == tag)
                            .expect("verified Core variant")
                    };
                    let i = rank(x.as_str());
                    i.cmp(&rank(y.as_str()))
                        .then_with(|| payload(&variants[i].1, xs, ys))
                }
                _ => crate::operations::order(a, b),
            }
        }),
        _ => crate::operations::order(a, b),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_eq_keeps_scalar_record_and_variant_semantics() {
        let span = Span::default();
        let eq = |a, b| {
            run(
                N::ValueEq,
                &[a, b],
                &IrTy::Bool,
                &[],
                None,
                span,
                |_, _| unreachable!(),
            )
            .unwrap()
            .truth()
        };
        let record =
            |name, field: &str, v| V::record(name, [(field.into(), v)].into(), span).unwrap();
        let bigint = |n: &str| {
            record(
                "std::exact::BigInt",
                "canonical",
                V::Lit(L::String(n.into())),
            )
        };
        let big = "123456789012345678901234567890";
        assert!(eq(bigint(big), bigint(big)));
        assert!(!eq(bigint(big), bigint("123456789012345678901234567891")));

        let wrapped = |tag, x| {
            let field = record("user::WgMap", "root", V::Lit(L::Float(x)));
            V::variant(tag, vec![field], span).unwrap()
        };
        let nan = wrapped("A", f64::NAN);
        assert!(!eq(nan.clone(), nan));
        assert!(eq(wrapped("A", -0.0), wrapped("A", 0.0)));
        assert!(!eq(wrapped("A", 1.0), wrapped("B", 1.0)));
        assert!(!eq(wrapped("A", 1.0), wrapped("A", 2.0)));
    }
}
