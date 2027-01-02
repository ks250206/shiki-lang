//! ADR 0282. Whole-array forms of the prelude's sorts and traversals.
//! Unsupported layouts use the portable Core bodies. Keyed flat heaps
//! must select the representation and its kernels together (see below).
use super::{IrTy, abi, ir};
use ir::Program;
use ir::core::Function;

mod checked_array;
mod formats;

/// Only this kernel can select |direction| >= 3. Such heaps require the
/// Native push, sink and sorted kernels: the portable bodies cannot see the
/// FIFO serials in Buffer.index. As with unkeyed flat heaps (ADR 0476),
/// updating a retained snapshot copies O(n) items, here with their ranks.
pub(super) const HEAP_KEY_DIRECTION: u32 = 0x1130;

/// `Array.with_capacity` after its bounds check (issue #1258). Codegen passes
/// the layout of the elements in the result scratch word (`reserved_layout`).
pub(super) const RESERVE_ARRAY: u32 = 0x1137;

/// `xs.sort_by_key(fn(i) { ys[i] })` (issue #1265). Codegen passes the field
/// of `ys` in the closure, plus one, in the result scratch word.
pub(super) const SORTED_BY_LOOKUP: u32 = 0x1138;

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
        ("SPLITN", 0x1126..=0x1126),
        ("REPLACE", 0x110b..=0x110b),
        ("REPLACEN", 0x1127..=0x1127),
        ("FFT", 0x110c..=0x110f),
        ("SORT_BY", 0x1110..=0x1110),
        ("PAR_CALLBACK", 0x1111..=0x1112),
        ("CRC32", 0x111b..=0x111b),
        ("DENSE", 0x111c..=0x1121),
        ("FFT_AXES", 0x1122..=0x1124),
        ("DISTINCT", 0x1129..=0x112b),
        ("HEAP", 0x112c..=0x1131),
        ("CHECKED_ARRAY", 0x1132..=0x1132),
        ("JSON_DOM", 0x1133..=0x1133),
        ("JSON_QUOTE", 0x1134..=0x1134),
        ("REGEX_GROUPS", 0x1135..=0x1135),
        ("RESERVE", 0x1136..=0x1137),
        ("SORTED_BY_LOOKUP", 0x1138..=0x1138),
        ("REGEX_SPAN", 0x1139..=0x1139),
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
    if option_repr && s.item.name == "std.octets::checked_array" && checked_array::matches(p, f) {
        return Some(0x1132);
    }
    if option_repr && let Some(op) = formats::kernel(p, f) {
        return Some(op);
    }
    if option_repr && let Some(op) = fft_kernel(p, f) {
        return Some(0x1100 + op);
    }
    if let Some(op) = dense_kernel(p, f) {
        return Some(0x1100 + op);
    }

    let params = s.params.iter().map(|v| &v.ty).collect::<Vec<_>>();
    if option_repr
        && s.item.name == "std.hash::native_crc32"
        && s.effects == ir::Effects::default()
        && matches!(params.as_slice(), [IrTy::Array(e)] if **e == IrTy::Int)
        && let IrTy::Adt(id, args) = &s.result
        && abi::is_builtin_result_adt(&p.adts[id.0])
        && args.as_slice() == [IrTy::Int, IrTy::String]
    {
        return Some(0x111b);
    }
    if option_repr && let Some(name) = s.item.name.strip_prefix("std.regex::") {
        use IrTy::{Adt, Array, Bool, String};
        let Adt(id, args) = &s.result else {
            return None;
        };
        let [ok, String] = args.as_slice() else {
            return None;
        };
        if !abi::is_builtin_result_adt(&p.adts[id.0]) || s.effects != Default::default() {
            return None;
        }
        return match (name, params.as_slice(), ok) {
            ("is_match", [String, String], Bool) => Some(0x1117),
            ("find", [String, String], Adt(id, args))
                if abi::is_builtin_option_adt(&p.adts[id.0]) && args.as_slice() == [String] =>
            {
                Some(0x1118)
            }
            ("find_all", [String, String], Array(e)) if **e == String => Some(0x1119),
            ("replace_all", [String, String, String], String) => Some(0x111a),
            _ => None,
        };
    }
    let ints = matches!(&s.result, IrTy::Array(e) if **e == IrTy::Int);
    // These private helpers have ordinary portable bodies. Match their
    // full signatures before selecting the provider-only packed kernel.
    if let Some(name) = s.item.name.strip_prefix("std.science::") {
        use super::columnar::record;
        use IrTy::{Array, F64, Int, Octets};
        if s.effects != ir::Effects::default() {
            return None;
        }
        return match (params.as_slice(), &s.result) {
            ([buf, Array(e)], out)
                if *buf == out
                    && matches!(record(p, buf, "std.octets::ByteBuf"), Some([raw, used]) if raw.ty == Octets && used.ty == Int) =>
            {
                match (name, &**e) {
                    ("pack_ints", Int) => Some(0x1113),
                    ("pack_floats", F64) => Some(0x1114),
                    _ => None,
                }
            }
            ([bytes, Int, Int], Array(e)) if matches!(record(p, bytes, "std.octets::Bytes"), Some([raw]) if raw.ty == Octets) => {
                match (name, &**e) {
                    ("unpack_ints", Int) => Some(0x1115),
                    ("unpack_floats", F64) => Some(0x1116),
                    _ => None,
                }
            }
            _ => None,
        };
    }
    let (module, name) = f.prelude_item()?;
    let tree = |t: &IrTy, i: usize| {
        matches!((t, &s.result), (IrTy::Adt(id, args), IrTy::Array(e))
            if p.adts[id.0].item.name == format!("{module}::WgTree") && args.get(i) == Some(&**e))
    };
    // `WgOr[T]`, whose failures the portable body words.
    let checked = |t: &IrTy| {
        matches!(&s.result, IrTy::Adt(id, args)
            if p.adts[id.0].item.name == format!("{module}::WgOr") && args.as_slice() == [t.clone()])
    };
    let op = match (name, params.as_slice()) {
        ("array_sorted", [IrTy::Array(_)]) if *params[0] == s.result => 1,
        ("sort_keyed", [IrTy::Array(_), IrTy::Array(_)]) if *params[0] == s.result => 2,
        // Other closures keep the portable loop, so do not select a kernel
        // (which also rules out a direct call) for a program without these.
        ("array_sort_by_key", [IrTy::Array(item), key])
            if **item == IrTy::Int
                && *params[0] == s.result
                && p.functions.iter().any(|g| lookup_key(g, key).is_some()) =>
        {
            return Some(SORTED_BY_LOOKUP);
        }
        ("array_reverse", [IrTy::Array(_)]) if *params[0] == s.result => 3,
        ("array_unique", [IrTy::Array(_)]) if *params[0] == s.result => 41,
        ("unique_keyed", [IrTy::Array(_), IrTy::Array(_)]) if *params[0] == s.result => 42,
        ("array_is_permutation_of", [IrTy::Array(_), IrTy::Array(_)])
            if params[0] == params[1] && s.result == IrTy::Bool =>
        {
            43
        }
        ("heap_key_direction", [IrTy::Function(args, key, effects), IrTy::Int])
            if args.len() == 1
                && *effects == Default::default()
                && s.result == IrTy::Int
                && primitive_key(key) =>
        {
            return Some(HEAP_KEY_DIRECTION);
        }
        ("heap_push_keyed", [IrTy::Array(t), x, IrTy::Int, IrTy::Function(..)])
            if **t == **x && *params[0] == s.result =>
        {
            49
        }
        ("heap_direction", [IrTy::Array(t), IrTy::Function(..), IrTy::Int])
            if s.result == IrTy::Int && structural_heap(p, f, t) =>
        {
            44
        }
        (
            "heap_rise" | "heap_sink" | "heap_sorted",
            [IrTy::Array(_), IrTy::Function(..), IrTy::Int],
        ) if *params[0] == s.result => match name {
            "heap_rise" => 45,
            "heap_sink" => 46,
            _ => 47,
        },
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
            if checked(&IrTy::String) =>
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
        ("tree_range", [t, lo, hi, IrTy::Bool])
            if lo == hi
                && **t == s.result
                && matches!(*t, IrTy::Adt(id, args)
                    if p.adts[id.0].item.name == format!("{module}::WgTree")
                        && args.first() == Some(*lo)) =>
        {
            37
        }
        ("string_splitn", [IrTy::String, IrTy::Int, IrTy::String])
            if checked(&IrTy::Array(Box::new(IrTy::String))) =>
        {
            38
        }
        ("string_replacen", [IrTy::String, IrTy::String, IrTy::String, IrTy::Int])
            if checked(&IrTy::String) =>
        {
            39
        }
        ("string_reverse", [IrTy::String]) if s.result == IrTy::String => 40,
        ("reserved_text", [IrTy::Int]) if s.result == IrTy::String => 54,
        ("reserved_array", [IrTy::Int]) if matches!(s.result, IrTy::Array(_)) => {
            return Some(RESERVE_ARRAY);
        }
        _ => return None,
    };
    Some(0x1100 + op)
}

/// Loops over F64 lanes in std.numpy, std.linalg and std.fft (ADR 0473). Their
/// bodies are ordinary Shiki with the same order of operations.
fn dense_kernel(p: &Program<Function>, f: &Function) -> Option<u32> {
    let s = &f.signature;
    let reals = |t: &IrTy| matches!(t, IrTy::Array(e) if **e == IrTy::F64);
    if s.effects != ir::Effects::default() || !reals(&s.result) {
        return None;
    }
    let params = s.params.iter().map(|v| &v.ty).collect::<Vec<_>>();
    match (s.item.name.as_str(), params.as_slice()) {
        (
            "std.numpy::matrix_product" | "std.linalg::matrix_product",
            [a, b, IrTy::Int, IrTy::Int, IrTy::Int],
        ) if reals(a) && reals(b) => Some(28),
        ("std.linalg::householder_qr", [a, IrTy::Int, IrTy::Int]) if reals(a) => Some(29),
        ("std.linalg::reduce_symmetric", [a, IrTy::Int, IrTy::Bool]) if reals(a) => Some(30),
        ("std.linalg::rotate_rows", [a, IrTy::Int, IrTy::Array(rows), turns])
            if reals(a) && **rows == IrTy::Int && reals(turns) =>
        {
            Some(31)
        }
        ("std.linalg::eliminate", [a, IrTy::Int, scales]) if reals(a) && reals(scales) => Some(32),
        ("std.linalg::substitute_rows", [a, b, IrTy::Int]) if reals(a) && reals(b) => Some(33),
        ("std.fft::real_parts", [IrTy::Array(e)]) if matches!(&**e, IrTy::Adt(id, _) if p.adts[id.0].item.name == "@Complex") => {
            Some(36)
        }
        _ => None,
    }
}

fn primitive_key(t: &IrTy) -> bool {
    matches!(
        t,
        IrTy::Int | IrTy::Bool | IrTy::Char | IrTy::F64 | IrTy::F32
    )
}

/// The actual closure id selects this descriptor at run time. A single
/// specialization can receive both a projection and an arbitrary callback.
/// The whole body must be the identity (3) or one projection (4 + field).
/// Even an unused checked operation could trap before returning the key.
pub(super) fn heap_key(f: &Function, ty: &IrTy) -> Option<i64> {
    use ir::core::{Exit, LiftedKind, Op};
    let IrTy::Function(args, key, effects) = ty else {
        return None;
    };
    let [b] = f.blocks.as_slice() else {
        return None;
    };
    let [_, item] = b.params.as_slice() else {
        return None;
    };
    if f.lifted != Some(LiftedKind::Lambda)
        || b.unwind.is_some()
        || !f.inline_path(0).is_empty()
        || !primitive_key(key)
        || args.as_slice() != std::slice::from_ref(&item.ty)
        || f.signature.result != **key
        || *effects != Default::default()
        || f.signature.effects != Default::default()
    {
        return None;
    }
    let Exit::Return(out) = b.terminator.as_ref()?.kind else {
        return None;
    };
    match b.instructions.as_slice() {
        [] if out == item.id => Some(3),
        [i] if out == i.result.id => match i.op {
            Op::Field(x, field) if x == item.id => i64::try_from(field.0).ok()?.checked_add(4),
            _ => None,
        },
        _ => None,
    }
}

/// The captured array of a closure whose whole body is `ys[i]`, as its field
/// plus one. Like `heap_key`, this is selected by the closure id at run time.
pub(super) fn lookup_key(f: &Function, ty: &IrTy) -> Option<i64> {
    use ir::core::{Exit, LiftedKind, Op};
    let IrTy::Function(args, key, effects) = ty else {
        return None;
    };
    let [b] = f.blocks.as_slice() else {
        return None;
    };
    let ([env, item], [ys, out]) = (b.params.as_slice(), b.instructions.as_slice()) else {
        return None;
    };
    let (Op::Capture(from, field), Op::Index(array, at)) = (&ys.op, &out.op) else {
        return None;
    };
    (f.lifted == Some(LiftedKind::Lambda)
        && b.unwind.is_none()
        && f.inline_path(0).is_empty()
        && args.as_slice() == [IrTy::Int]
        && item.ty == IrTy::Int
        && f.signature.result == **key
        && matches!(&ys.result.ty, IrTy::Array(e) if e == key)
        && *effects == Default::default()
        && f.signature.effects == Default::default()
        && (*from, *array, *at) == (env.id, ys.result.id, item.id)
        && matches!(b.terminator.as_ref()?.kind, Exit::Return(x) if x == out.result.id))
    .then_some(i64::try_from(field.0).ok()?.checked_add(1)?)
}

/// Whether the order of `item`, which the constructors of an unkeyed heap give
/// to `heap_direction`, is the structural one of `value_compare`. Any other
/// order can run user code.
fn structural_heap(p: &Program<Function>, f: &Function, item: &IrTy) -> bool {
    use ir::core::{Callee, Exit, Op};
    use ir::intrinsic::Intrinsic;
    let structural = |f: &Function| {
        let [b] = f.blocks.as_slice() else {
            return false;
        };
        let ([_, a, c], [i], Some(end)) = (
            b.params.as_slice(),
            b.instructions.as_slice(),
            b.terminator.as_ref(),
        ) else {
            return false;
        };
        a.ty == *item
            && c.ty == *item
            && matches!(&i.op, Op::Intrinsic(Intrinsic::ValueCmp, xs)
                if xs[..] == [a.id, c.id] || xs[..] == [c.id, a.id])
            && matches!(end.kind, Exit::Return(x) if x == i.result.id)
    };
    p.functions.iter().any(|caller| {
        let code = || caller.blocks.iter().flat_map(|b| &b.instructions);
        code().any(|i| {
            let Op::Call {
                target: Callee::Direct(id),
                args,
                ..
            } = &i.op
            else {
                return false;
            };
            std::ptr::eq(&p.functions[id.0], f)
                && code().any(|i| {
                    i.result.id == args[1]
                        && matches!(i.op, Op::Closure(id, _) if structural(&p.functions[id.0]))
                })
        })
    })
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
    if let Some(name) = s.item.name.strip_prefix("std.fft::transform_") {
        let (IrTy::Int, true) = (&**input, complex(output)) else {
            return None;
        };
        return match (name, s.params.as_slice()) {
            ("axes", [_, xs, skip, inverse])
                if xs.ty == IrTy::Array(output.clone())
                    && skip.ty == IrTy::Bool
                    && inverse.ty == IrTy::Bool =>
            {
                Some(34)
            }
            ("real", [_, xs]) if xs.ty == IrTy::Array(Box::new(IrTy::F64)) => Some(35),
            _ => None,
        };
    }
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

/// Private descriptor in the first callback scratch word (sequence.c).
/// The low word selects the argument itself (1) or field k (2+k).
const DESCENDING: i64 = 1 << 32;
const CHECKED: i64 = 1 << 33;
const TEXT: i64 = 1 << 34;

/// Prove the entire comparator by interpreting it over the three possible
/// orders of a *single* key. Never substitute sample integers for the keys:
/// only comparisons between them are known. A subtraction is allowed only
/// as the final operation and needs a runtime range check.
pub(super) fn sort_key(f: &Function) -> Option<i64> {
    use ir::core::{Compare, Exit, LiftedKind, Op};
    use ir::intrinsic::Intrinsic;
    use std::collections::BTreeMap;

    #[derive(Clone, Copy)]
    enum Value {
        Key(bool), // right argument
        Known(i64),
    }
    use Value::{Key, Known};

    let [_, a, b] = f.blocks.first()?.params.as_slice() else {
        return None;
    };
    if f.lifted != Some(LiftedKind::Lambda) || a.ty != b.ty || f.signature.result != IrTy::Int {
        return None;
    }
    let (column, ty) = match a.ty {
        IrTy::Int | IrTy::String => (1, &a.ty),
        _ => {
            let first = f.blocks[0].instructions.first()?;
            let Op::Field(_, k) = first.op else {
                return None;
            };
            (u32::try_from(k.0).ok()?.checked_add(2)?, &first.result.ty)
        }
    };
    let text = match ty {
        IrTy::Int => false,
        IrTy::String => true,
        _ => return None,
    };
    let mut flags = if text { TEXT } else { 0 };
    let mut evaluate = |order: i64| {
        let mut values = BTreeMap::new();
        if column == 1 {
            values.extend([(a.id, Key(false)), (b.id, Key(true))]);
        }
        let mut at = 0;
        // A repeated block might be a loop. Bound the proof and reject it.
        let mut seen = vec![false; f.blocks.len()];
        while !seen[at] {
            seen[at] = true;
            let block = &f.blocks[at];
            if block.unwind.is_some() || !f.inline_path(at).is_empty() {
                return None;
            }
            let exit = &block.terminator.as_ref()?.kind;
            for i in &block.instructions {
                let compare = |x, y| match (*values.get(&x)?, *values.get(&y)?) {
                    (Key(l), Key(r)) => Some(if l == r {
                        0
                    } else if l {
                        -order
                    } else {
                        order
                    }),
                    (Known(l), Known(r)) => Some(l.cmp(&r) as i64),
                    _ => None,
                };
                let value = match i.op {
                    Op::Field(v, k) if k.0 + 2 == column as usize && (v == a.id || v == b.id) => {
                        Key(v == b.id)
                    }
                    Op::Literal(ir::Literal::Int(n)) => Known(n),
                    Op::CheckedSub(x, y)
                        if !text
                            && f.blocks.len() == 1
                            && matches!(exit, Exit::Return(v) if *v == i.result.id)
                            && matches!(
                                (values.get(&x), values.get(&y)),
                                (Some(Key(_)), Some(Key(_)))
                            ) =>
                    {
                        flags |= CHECKED;
                        Known(compare(x, y)?)
                    }
                    Op::Intrinsic(Intrinsic::ValueCmp, ref args) if text => {
                        let [x, y] = args.as_slice() else { return None };
                        Known(compare(*x, *y)?)
                    }
                    Op::Compare(c, x, y) => {
                        let n = compare(x, y)?;
                        Known(i64::from(match c {
                            Compare::Eq => n == 0,
                            Compare::Ne => n != 0,
                            Compare::Lt => n < 0,
                            Compare::Le => n <= 0,
                            Compare::Gt => n > 0,
                            Compare::Ge => n >= 0,
                        }))
                    }
                    _ => return None,
                };
                values.insert(i.result.id, value);
            }
            let edge = match exit {
                Exit::Return(v) => {
                    let Known(n) = values.get(v)? else {
                        return None;
                    };
                    return Some(*n);
                }
                Exit::Jump(edge) => edge,
                Exit::Branch {
                    condition,
                    then_,
                    else_,
                } => {
                    let Known(test) = values.get(condition)? else {
                        return None;
                    };
                    if *test != 0 { then_ } else { else_ }
                }
                _ => return None,
            };
            at = edge.target.0;
            for (param, arg) in f.blocks[at].params.iter().zip(&edge.args) {
                let Known(n) = *values.get(arg)? else {
                    return None;
                };
                values.insert(param.id, Known(n));
            }
        }
        None
    };
    let direction = match [evaluate(-1)?, evaluate(0)?, evaluate(1)?] {
        [-1, 0, 1] => 0,
        [1, 0, -1] => DESCENDING,
        _ => return None,
    };
    Some(i64::from(column) | flags | direction)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_key_requires_a_total_primitive_projection() {
        let descriptor = |ty: &str, result: &str, body: &str| {
            let src = format!(
                "struct Row {{ name: String, k: Int }}
                 fn key() -> fn({ty}) -> {result} {{ fn(x: {ty}) {{ {body} }} }}
                 fn main() {{ let _ = key() }}"
            );
            let ast = shiki_syntax::parse(&src).unwrap();
            let checked = crate::check(&ast).unwrap();
            let p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let key = p
                .functions
                .iter()
                .find(|f| f.signature.item.name == "key")
                .unwrap();
            let lambda = p.functions.iter().find(|f| f.lifted.is_some()).unwrap();
            heap_key(lambda, &key.signature.result)
        };
        for ty in ["Int", "Bool", "Char", "F64", "F32"] {
            assert_eq!(descriptor(ty, ty, "x"), Some(3));
        }
        assert_eq!(descriptor("Row", "Int", "x.k"), Some(5));
        assert_eq!(descriptor("Row", "String", "x.name"), None);
        assert_eq!(descriptor("Row", "Row", "x"), None);
        for body in ["1 / x.k", "let _ = x.k + 1; x.k", "assert x.k > 0; x.k"] {
            assert_eq!(descriptor("Row", "Int", body), None);
        }
    }

    #[test]
    fn sort_key_proves_all_three_orders_and_rejects_other_work() {
        let descriptor = |body: &str| {
            let src = format!(
                "struct Row {{ k: Int, n: Int }}
                 fn comparator() -> fn(Row, Row) -> Int {{ fn(a: Row, b: Row) {{ {body} }} }}
                 fn main() {{ let _ = comparator() }}"
            );
            let ast = shiki_syntax::parse(&src).unwrap();
            let checked = crate::check(&ast).unwrap();
            let p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            sort_key(p.functions.iter().find(|f| f.lifted.is_some()).unwrap())
        };
        assert_eq!(descriptor("a.k - b.k"), Some(2 | CHECKED));
        assert_eq!(descriptor("b.n - a.n"), Some(3 | CHECKED | DESCENDING));
        assert_eq!(
            descriptor("if a.k < b.k { -1 } else if a.k > b.k { 1 } else { 0 }"),
            Some(2)
        );
        assert_eq!(
            descriptor("if b.k <= a.k { if b.k == a.k { 0 } else { -1 } } else { 1 }"),
            Some(2 | DESCENDING)
        );
        for body in [
            "if a.k <= b.k { -1 } else { 1 }",
            "if a.k < b.k { -1 } else if a.k > b.k { 1 } else { a.n - b.n }",
            "if a.k == b.k { 0 } else { a.k - b.k }",
            "let _ = a.k + 1; if a.k < b.k { -1 } else if a.k > b.k { 1 } else { 0 }",
        ] {
            assert_eq!(descriptor(body), None, "{body}");
        }
    }

    #[test]
    fn lookup_key_accepts_only_an_index_into_a_capture() {
        let descriptor = |ty: &str, key: &str, body: &str| {
            let src = format!(
                "fn key(ys: Array[{ty}], n: Int, zs: Array[{ty}]) -> fn(Int) -> {key} {{ fn(i: Int) {{ {body} }} }}
                 fn main() {{ let _ = key([], 0, []) }}"
            );
            let ast = shiki_syntax::parse(&src).unwrap();
            let checked = crate::check(&ast).unwrap();
            let p = ir::lower_checked_to_core_with(&checked, ir::Extensions::NATIVE).unwrap();
            let key = p
                .functions
                .iter()
                .find(|f| f.signature.item.name == "key")
                .unwrap();
            let lambda = p.functions.iter().find(|f| f.lifted.is_some()).unwrap();
            lookup_key(lambda, &key.signature.result)
        };
        for ty in ["Int", "F64", "String", "(Int, F64)", "Array[Int]"] {
            assert_eq!(descriptor(ty, ty, "ys[i]"), Some(1), "{ty}");
        }
        for body in [
            "i",
            "ys[0]",
            "ys[n]",
            "ys[i + 1]",
            "ys[ys[i]]",
            "ys[i] + 1",
            "if i < n { ys[i] } else { zs[i] }",
            "let _ = zs[i]; ys[i]",
            "let _ = n / i; ys[i]",
            "assert i > 0; ys[i]",
        ] {
            assert_eq!(descriptor("Int", "Int", body), None, "{body}");
        }
    }
}
