//! ADR 0282. Whole-array forms of the prelude's sorts and traversals. Each
//! has a portable Core body with the same result, which also runs whenever
//! the runtime does not cover a layout.
use super::{IrTy, abi, ir};
use ir::Program;
use ir::core::Function;

/// Trim the C runtime for a single AOT object. Use the same signature
/// checks as code generation, allowing either option layout. A shared
/// runtime (including the JIT) still builds every kernel by default.
pub fn sequence_defines(p: &Program<Function>) -> String {
    let mut used = std::collections::BTreeSet::new();
    for f in &p.functions {
        if let Some(op) = kernel(p, f, true) {
            used.insert(op);
        }
    }
    let mut prefix = String::new();
    for (name, codes) in [
        ("JOIN", 0x1108..=0x1108),
        ("SPLIT", 0x110a..=0x110a),
        ("REPLACE", 0x110b..=0x110b),
        ("FFT", 0x110c..=0x110f),
        ("SORT_BY", 0x1110..=0x1110),
        ("PAR_CALLBACK", 0x1111..=0x1112),
    ] {
        if used.range(codes).next().is_none() {
            prefix.push_str(&format!("#define SHIKI_NO_{name} 1\n"));
        }
    }
    if !super::ad::present(p) {
        prefix.push_str("#define SHIKI_NO_AD_PRODUCT 1\n");
    }
    if !super::columnar::uses_csv_reader(p) {
        prefix.push_str("#define SHIKI_NO_CSV_READER 1\n");
    }
    prefix
}

/// The private operation of `shiki_rt_simd`, mirrored in `sequence.c`.
pub(super) fn kernel(p: &Program<Function>, f: &Function, option_repr: bool) -> Option<u32> {
    let s = &f.signature;
    if option_repr && let Some(op) = fft_kernel(p, f) {
        return Some(0x1100 + op);
    }

    let params = s.params.iter().map(|v| &v.ty).collect::<Vec<_>>();
    let ints = matches!(&s.result, IrTy::Array(e) if **e == IrTy::Int);
    // These private helpers have ordinary portable bodies. Match their
    // full signatures before selecting the provider-only packed kernel.
    if let Some(name) = s.item.name.strip_prefix("std.science::") {
        use IrTy::{Array, F64, Int};
        let Array(result) = &s.result else {
            return None;
        };
        return match (name, params.as_slice(), &**result) {
            ("pack_ints", [Array(e)], Int) if **e == Int => Some(0x1113),
            ("pack_floats", [Array(e)], Int) if **e == F64 => Some(0x1114),
            ("unpack_ints", [Array(e), Int, Int], Int) if **e == Int => Some(0x1115),
            ("unpack_floats", [Array(e), Int, Int], F64) if **e == Int => Some(0x1116),
            _ => None,
        };
    }
    let (module, name) = f.prelude_item()?;
    let tree = |t: &IrTy, i: usize| {
        matches!((t, &s.result), (IrTy::Adt(id, args), IrTy::Array(e))
            if p.adts[id.0].item.name == format!("{module}::WgTree") && args.get(i) == Some(&**e))
    };
    let op = match (name, params.as_slice()) {
        ("array_sorted", [IrTy::Array(_)]) if *params[0] == s.result => 1,
        ("sort_keyed", [IrTy::Array(_), IrTy::Array(_)]) if *params[0] == s.result => 2,
        ("array_reverse", [IrTy::Array(_)]) if *params[0] == s.result => 3,
        ("window_items", [IrTy::Int, IrTy::Int]) if ints => 4,
        ("sorted_keys", [t]) if tree(t, 0) => 5,
        ("sorted_values", [t]) if tree(t, 1) => 6,
        ("array_concat" | "array_extend", [IrTy::Array(_), _])
            if params[0] == params[1] && *params[0] == s.result =>
        {
            7
        }
        ("array_join", [IrTy::Array(e), IrTy::String])
            if **e == IrTy::String && s.result == IrTy::String =>
        {
            8
        }
        ("string_to_f64", [IrTy::String])
            if option_repr
                && matches!(&s.result, IrTy::Adt(id, args)
                if abi::is_builtin_option_adt(&p.adts[id.0]) && args.as_slice() == [IrTy::F64]) =>
        {
            9
        }
        ("string_split", [IrTy::String, IrTy::String]) if matches!(&s.result, IrTy::Array(e) if **e == IrTy::String) => {
            10
        }
        ("string_replace", [IrTy::String, IrTy::String, IrTy::String])
            if matches!(&s.result, IrTy::Adt(id, args)
                if p.adts[id.0].item.name == format!("{module}::WgOr")
                    && args.as_slice() == [IrTy::String]) =>
        {
            11
        }
        ("sort_between", [IrTy::Array(_), IrTy::Function(_, result, effects)])
            if *params[0] == s.result
                && **result == IrTy::Int
                && *effects == Default::default() =>
        {
            16
        }
        ("array_par_map" | "array_par_partials", [IrTy::Array(t), _])
            if f.parallel_leaf()
                && *params[0] == s.result
                && matches!(**t, IrTy::Int | IrTy::F64) =>
        {
            if f.parallel_elements() {
                17
            } else {
                18
            }
        }
        _ => return None,
    };
    Some(0x1100 + op)
}

// Only the ordinary owner-backed Result layout can wrap the packed buffer.
fn fft_kernel(p: &Program<Function>, f: &Function) -> Option<u32> {
    let s = &f.signature;
    let IrTy::Adt(id, args) = &s.result else {
        return None;
    };
    let [IrTy::Array(output), IrTy::String] = args.as_slice() else {
        return None;
    };
    if !abi::is_builtin_result_adt(&p.adts[id.0]) {
        return None;
    }
    let complex =
        |ty: &IrTy| matches!(ty, IrTy::Adt(id, _) if p.adts[id.0].item.name == "@Complex");
    let IrTy::Array(input) = &s.params.first()?.ty else {
        return None;
    };
    match (f.prelude_item().map(|(_, name)| name), s.params.as_slice()) {
        (Some("complex_fft"), [_]) if complex(input) && input == output => Some(12),
        (Some("complex_ifft"), [_]) if complex(input) && input == output => Some(13),
        (Some("complex_real_fft"), [_, half])
            if **input == IrTy::F64 && complex(output) && half.ty == IrTy::Bool =>
        {
            Some(14)
        }
        (None, [_, n])
            if s.item.name == "std.fft::irfft"
                && complex(input)
                && **output == IrTy::F64
                && n.ty == IrTy::Int =>
        {
            Some(15)
        }
        _ => None,
    }
}

/// Two argument slots follow the kernel result. Codegen resolves the
/// uniform callback once per invocation, before entering the C loop.
pub(super) fn callback(code: u32) -> bool {
    matches!(code, 0x1110..=0x1112)
}

/// A subtraction comparator may use stable radix order if the runtime can
/// prove that *all* subtractions fit. 1 is the Int itself, 2+k is field k.
pub(super) fn sort_key(f: &Function) -> Option<i64> {
    use ir::core::{Exit, LiftedKind, Op};
    let [block] = f.blocks.as_slice() else {
        return None;
    };
    let [_, a, b] = block.params.as_slice() else {
        return None;
    };
    if f.lifted != Some(LiftedKind::Lambda)
        || block.unwind.is_some()
        || !f.inline_path(0).is_empty()
    {
        return None;
    }
    let (sub, fields) = block.instructions.split_last()?;
    let Op::CheckedSub(x, y) = sub.op else {
        return None;
    };
    if !matches!(block.terminator.as_ref()?.kind, Exit::Return(id) if id == sub.result.id) {
        return None;
    }
    match fields {
        [] if (x, y) == (a.id, b.id) => Some(1),
        [left, right] if (x, y) == (left.result.id, right.result.id) => {
            let (Op::Field(l, i), Op::Field(r, j)) = (&left.op, &right.op) else {
                return None;
            };
            (*l == a.id && *r == b.id && i == j).then_some(i.0 as i64 + 2)
        }
        _ => None,
    }
}
