//! ADR 0329. Match closed std.data and std.csv signatures before selecting a slot kernel.
//! Generic Series of user values (including nested options) keep their Core body.
use super::{IrTy, abi, ir};
use ir::core::Function;
use ir::{Program, Shape};

#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Int,
    Bool,
    Strings,
    Ints,
    Bools,
    Floats,
    OptInts,
    OptBools,
    OptStrings,
    OptFloats,
    Aggregate,
    Pair,
    IntGroups,
    StringGroups,
    JoinIndices,
    Join,
    Totals,
    Present,
    Bytes,
    TextReader,
    ReaderStep,
    OptionalRow,
    StreamResult,
    RowBudget,
    RecordResult,
    Other,
}

// The streaming kernel projects these private fields by position. Match
// only the native provider layout, not the public String-backed reader.
pub(super) fn record<'a>(
    p: &'a Program<Function>,
    ty: &IrTy,
    name: &str,
) -> Option<&'a [ir::Field]> {
    if let IrTy::Adt(id, args) = ty
        && args.is_empty()
        && p.adts[id.0].item.name == name
        && let Shape::Record(fields) = &p.adts[id.0].shape
    {
        Some(fields)
    } else {
        None
    }
}

fn csv_bytes(p: &Program<Function>, ty: &IrTy) -> bool {
    matches!(record(p, ty, "std.octets::Bytes"), Some([raw]) if raw.ty == IrTy::Octets)
}

fn kind(p: &Program<Function>, ty: &IrTy) -> Kind {
    use Kind::*;
    match ty {
        IrTy::Int => Int,
        IrTy::Bool => Bool,
        IrTy::Array(t) => match &**t {
            IrTy::Int => Ints,
            IrTy::Bool => Bools,
            IrTy::F64 => Floats,
            IrTy::String => Strings,
            IrTy::Adt(id, args) if abi::is_builtin_option_adt(&p.adts[id.0]) => {
                match args.as_slice() {
                    [IrTy::Int] => OptInts,
                    [IrTy::Bool] => OptBools,
                    [IrTy::String] => OptStrings,
                    [IrTy::F64] => OptFloats,
                    _ => Other,
                }
            }
            _ => Other,
        },
        IrTy::Adt(id, args) => {
            let adt = &p.adts[id.0];
            if abi::is_builtin_option_adt(adt) {
                return match args.as_slice() {
                    [IrTy::Array(_)] => Present,
                    [t] if kind(p, t) == ReaderStep => OptionalRow,
                    _ => Other,
                };
            }
            if csv_bytes(p, ty) {
                return Bytes;
            }
            if let Some([bytes, at, index, end, header, options]) =
                record(p, ty, "std.csv::TextReader")
                && bytes.item.name == "bytes"
                && csv_bytes(p, &bytes.ty)
                && at.item.name == "at"
                && at.ty == IrTy::Int
                && index.item.name == "index"
                && index.ty == IrTy::Int
                && end.item.name == "end"
                && end.ty == IrTy::Int
                && header.item.name == "header"
                && matches!(&header.ty, IrTy::Array(t) if **t == IrTy::String)
                && options.item.name == "options"
                && let Some(opts) = record(p, &options.ty, "std.csv::Options")
                && opts.iter().map(|f| (f.item.name.as_str(), &f.ty)).eq([
                    ("delimiter", &IrTy::Char),
                    ("quote", &IrTy::Char),
                    ("decimal", &IrTy::Char),
                    ("header", &IrTy::Bool),
                    ("bom", &IrTy::Bool),
                    ("ignore_unknown", &IrTy::Bool),
                ])
            {
                return TextReader;
            }
            if abi::is_builtin_result_adt(adt)
                && let [ok, IrTy::String] = args.as_slice()
            {
                return match kind(p, ok) {
                    OptionalRow => StreamResult,
                    RowBudget => RecordResult,
                    OptInts => Totals,
                    JoinIndices => Join,
                    _ => Other,
                };
            }
            if adt.item.name == "std.data::Aggregate"
                && let Shape::Enum(v) = &adt.shape
                && v.iter().all(|(_, fields)| fields.is_empty())
                && v.iter().map(|(tag, _)| tag.name.as_str()).eq([
                    "std.data::Sum",
                    "std.data::Count",
                    "std.data::Min",
                    "std.data::Max",
                    "std.data::Mean",
                ])
            {
                return Aggregate;
            }
            if adt.item.name == "@tuple"
                && let Shape::Record(fields) = &adt.shape
                && fields.len() == args.len()
                && fields
                    .iter()
                    .enumerate()
                    .all(|(i, f)| f.ty == IrTy::Param(ir::TypeParamId(i)))
            {
                return match args
                    .iter()
                    .map(|a| kind(p, a))
                    .collect::<Vec<_>>()
                    .as_slice()
                {
                    [OptStrings, TextReader] => ReaderStep,
                    [OptStrings, Int, Int] => RowBudget,
                    [Ints, Ints] => Pair,
                    [OptInts, Ints] => IntGroups,
                    [OptStrings, Ints] => StringGroups,
                    [Ints, Ints, Bool] => JoinIndices,
                    _ => Other,
                };
            }
            Other
        }
        _ => Other,
    }
}

// Both entry points use the same scanner. The streaming wrapper returns
// a boxed Result[Option[...]], the internal reader an unboxed Result.
fn csv_kernel(p: &Program<Function>, f: &Function) -> Option<u32> {
    use Kind::*;
    let s = &f.signature;
    let name = s.item.name.strip_prefix("std.csv::")?;
    if p.modules[s.module.0].name != "std.csv"
        || !matches!(name, "csv_read_record" | "next_text")
        || !s.effects.operations.is_empty()
        || s.effects.tail.is_some()
    {
        return None;
    }
    let params = s.params.iter().map(|v| kind(p, &v.ty)).collect::<Vec<_>>();
    match (name, params.as_slice(), kind(p, &s.result)) {
        ("csv_read_record", [Bytes, Int, Bytes, Int, Int, Int], RecordResult) => {
            Some(0x1000 + 19 * 8)
        }
        ("next_text", [TextReader], StreamResult) => Some(0x1000 + 20 * 8),
        _ => None,
    }
}

pub(super) fn uses_csv_reader(p: &Program<Function>) -> bool {
    p.functions.iter().any(|f| csv_kernel(p, f).is_some())
}

pub(super) fn kernel(p: &Program<Function>, f: &Function) -> Option<u32> {
    use Kind::*;
    let s = &f.signature;
    if s.item.name.starts_with("std.csv::") {
        return csv_kernel(p, f);
    }
    let name = s.item.name.strip_prefix("std.data::")?;
    if p.modules[s.module.0].name != "std.data" {
        return None;
    }
    let params = s.params.iter().map(|v| kind(p, &v.ty)).collect::<Vec<_>>();
    let result = kind(p, &s.result);
    let lane = match params.first()? {
        Ints | OptInts => 1,
        Floats | OptFloats => 2,
        Bools | OptBools => 3,
        Strings | OptStrings => 4,
        _ => 0,
    };
    let nullable = matches!(params[0], OptInts | OptBools | OptFloats | OptStrings);
    // Private operation range of shiki_rt_simd, mirrored in columnar.c.
    let op = match (name, params.as_slice(), result) {
        ("all_present", [Ints], OptInts)
        | ("all_present", [Floats], OptFloats)
        | ("all_present", [Bools], OptBools)
        | ("all_present", [Strings], OptStrings) => 1,
        ("any_missing", [_], Bool) if nullable => 2,
        ("missing_count", [_], Int) if nullable => 3,
        ("all_finite", [OptFloats], Bool) => 4,
        ("present_values", [_], Present) if nullable => {
            let IrTy::Adt(_, args) = &s.result else {
                return None;
            };
            if !matches!(
                (params[0], kind(p, &args[0])),
                (OptInts, Ints) | (OptFloats, Floats) | (OptStrings, Strings) | (OptBools, Bools)
            ) {
                return None;
            }
            5
        }
        ("take_values", [a, Ints], r) if nullable && *a == r => 6,
        ("outer_take_values", [a, Ints], r) if nullable && *a == r => 7,
        ("mask_indices", [Bools], Ints) => 8,
        ("first_indices", [Int], Ints) => 9,
        ("split_missing", [_], Pair) if nullable => 10,
        ("string_groups", [OptStrings], StringGroups) | ("int_groups", [OptInts], IntGroups) => 11,
        ("bucket_counts", [Ints, Int], Ints) => 12,
        ("present_counts", [_, Ints, Int], Ints) if nullable => 13,
        ("int_means", [OptInts, Ints, Int], OptFloats) => 14,
        ("int_totals", [OptInts, Ints, Int, Aggregate], Totals) => 15,
        ("float_totals", [OptFloats, Ints, Int, Aggregate], OptFloats) => 16,
        ("string_join_index", [OptStrings, OptStrings, Bool, Int], Join)
        | ("int_join_index", [OptInts, OptInts, Bool, Int], Join) => 17,
        ("pack_nullable", [a], r) if nullable && *a == r => 18,
        _ => return None,
    };
    Some(0x1000 + op * 8 + lane)
}
