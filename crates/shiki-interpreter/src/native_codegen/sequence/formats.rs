//! #1256. Whole functions of the std.serde and std.regex facades that
//! `sequence.c` runs natively. It builds and reads the values of these
//! types itself, so match their declarations along with the signature.
use super::super::columnar::record;
use super::{Function, IrTy, Program, abi, ir};
use ir::Shape;

/// The payload of a `Result[T, String]`.
fn fallible<'a>(p: &Program<Function>, ty: &'a IrTy) -> Option<&'a IrTy> {
    let IrTy::Adt(id, args) = ty else { return None };
    match args.as_slice() {
        [ok, IrTy::String] if abi::is_builtin_result_adt(&p.adts[id.0]) => Some(ok),
        _ => None,
    }
}

/// The elements of an ordinary two-element tuple.
fn pair<'a>(p: &Program<Function>, ty: &'a IrTy) -> Option<[&'a IrTy; 2]> {
    let IrTy::Adt(id, args) = ty else { return None };
    let adt = &p.adts[id.0];
    let (Shape::Record(fields), [a, b]) = (&adt.shape, args.as_slice()) else {
        return None;
    };
    let declared = |f: &ir::Field, i: usize| f.ty == IrTy::Param(ir::TypeParamId(i));
    (adt.item.name == "@tuple"
        && matches!(fields.as_slice(), [x, y] if declared(x, 0) && declared(y, 1)))
    .then_some([a, b])
}

/// `std.serde.Value` with the tags of `dom_shapes` in sequence.c.
fn document(p: &Program<Function>, ty: &IrTy) -> bool {
    use IrTy::{Array, Bool, F64, Int, String};
    let IrTy::Adt(id, args) = ty else {
        return false;
    };
    let adt = &p.adts[id.0];
    let Shape::Enum(variants) = &adt.shape else {
        return false;
    };
    let [null, rest @ ..] = variants.as_slice() else {
        return false;
    };
    let named = |got: &str, want: &str| got.rsplit([':', '.']).next() == Some(want);
    args.is_empty()
        && adt.item.name == "std.serde::Value"
        && adt.named_variants.is_empty()
        && named(&null.0.name, "Null")
        && null.1.is_empty()
        && rest.len() == 6
        && rest
            .iter()
            .zip(["Bool", "Int", "Float", "Text", "List", "Object"])
            .all(|((tag, fields), want)| {
                named(&tag.name, want)
                    && matches!((want, fields.as_slice()), (_, [f]) if match (want, &f.ty) {
                        ("Bool", Bool) | ("Int", Int) | ("Float", F64) | ("Text", String) => true,
                        ("List", Array(e)) => **e == *ty,
                        ("Object", Array(e)) => {
                            matches!(pair(p, e), Some([String, v]) if v == ty)
                        }
                        _ => false,
                    })
            })
}

pub(super) fn kernel(p: &Program<Function>, f: &Function) -> Option<u32> {
    use IrTy::{Int, String};
    let s = &f.signature;
    if s.effects != ir::Effects::default() {
        return None;
    }
    let params = s.params.iter().map(|v| &v.ty).collect::<Vec<_>>();
    let bytes = |ty: &IrTy| matches!(record(p, ty, "std.octets::Bytes"), Some([raw]) if raw.ty == IrTy::Octets);
    match (s.item.name.as_str(), params.as_slice()) {
        ("std.serde::native_parse", [String])
            if fallible(p, &s.result).is_some_and(|ty| document(p, ty)) =>
        {
            Some(0x1133)
        }
        ("std.serde::j_append_quote", [String, String]) if s.result == String => Some(0x1134),
        ("std.regex::span", [data, Int])
            if bytes(data)
                && matches!(&s.result, IrTy::Adt(id, args)
                    if p.adts[id.0].item.name == "@tuple" && args.as_slice() == [Int, Int, Int]) =>
        {
            Some(0x1139)
        }
        ("std.regex::groups", [data, Int, input]) if bytes(data) && bytes(input) => {
            let [row, Int] = pair(p, fallible(p, &s.result)?)? else {
                return None;
            };
            matches!(row, IrTy::Array(e) if matches!(&**e, IrTy::Adt(id, args)
                if abi::is_builtin_option_adt(&p.adts[id.0]) && args.as_slice() == [String]))
            .then_some(0x1135)
        }
        _ => None,
    }
}
