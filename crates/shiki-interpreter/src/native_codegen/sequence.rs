//! ADR 0282. Whole-array forms of the prelude's sorts and traversals. Each
//! has a portable Core body with the same result, which also runs whenever
//! the runtime does not cover a layout.
use super::{IrTy, abi, ir};
use ir::Program;
use ir::core::Function;

/// The private operation of `shiki_rt_simd`, mirrored in `sequence.c`.
pub(super) fn kernel(p: &Program<Function>, f: &Function, option_repr: bool) -> Option<u32> {
    let s = &f.signature;
    let (module, name) = s.item.name.rsplit_once("::")?;
    if !matches!(module, "<prelude>" | "std::wasmgc_prelude") {
        return None;
    }
    let params = s.params.iter().map(|v| &v.ty).collect::<Vec<_>>();
    let ints = matches!(&s.result, IrTy::Array(e) if **e == IrTy::Int);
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
        _ => return None,
    };
    Some(0x1100 + op)
}
