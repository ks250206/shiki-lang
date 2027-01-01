//! Portable receiver methods. Type checking and compatibility snapshots use
//! the same signature resolver. Inference creates a fresh U for each map/fold.
use crate::Ty;
use Ty::{Array, Bool, Int, Iterator, Map, Set};
use shiki_syntax::{Dtype, Numeric, Width};

pub const COMPLEX_STATICS: &[&str] = &["zero", "one", "i", "from_real", "from_imag", "from_polar"];
pub const COMPLEX_METHODS: &[&str] = &[
    "exp",
    "ln",
    "sqrt",
    "pow",
    "pow_real",
    "sin",
    "cos",
    "tan",
    "sinh",
    "cosh",
    "tanh",
    "asin",
    "acos",
    "atan",
    "to_polar",
    "norm_sq",
    "inv",
    "scale",
    "approx_eq",
];

pub const METHODS: &[&str] = &[
    "abs",
    "abs_diff",
    "acos",
    "acosh",
    "add",
    "add_bias",
    "add_scaled",
    "all",
    "and",
    "and_then",
    "any",
    "asin",
    "asinh",
    "atan",
    "atan2",
    "atanh",
    "back",
    "binary_search",
    "binary_search_by_key",
    "bit",
    "bottom_k",
    "bottom_k_by_key",
    "byte_len",
    "cbrt",
    "ceil",
    "chain",
    "char_byte_indices",
    "char_indices",
    "chars",
    "checked_abs",
    "checked_add",
    "checked_div",
    "checked_mul",
    "checked_neg",
    "checked_pow",
    "checked_rem",
    "checked_sub",
    "chunks",
    "chunks_exact",
    "clamp",
    "collect",
    "collect_string",
    "concat",
    "contains",
    "contains_key",
    "contains_value",
    "coordinates",
    "copysign",
    "cos",
    "cosh",
    "count",
    "count_ones",
    "count_zeros",
    "counts",
    "cycle",
    "dedup",
    "dedup_by_key",
    "difference",
    "div",
    "div_euclid",
    "ends_with",
    "entries",
    "enumerate",
    "eq_ignore_case",
    "err",
    "exp",
    "exp2",
    "exp_m1",
    "expect",
    "expect_err",
    "extend",
    "fft",
    "file_name",
    "fill",
    "filter",
    "filter_map",
    "find",
    "find_map",
    "first",
    "next",
    "flat_map",
    "flatten",
    "floor",
    "fold",
    "for_each",
    "format",
    "fract",
    "front",
    "gcd",
    "get",
    "get_or",
    "grad",
    "group_by",
    "group_by_key",
    "hvp",
    "hypot",
    "ifft",
    "ilog10",
    "ilog2",
    "index_of",
    "insert",
    "intersection",
    "intersperse",
    "is_alphabetic",
    "is_alphanumeric",
    "is_ascii",
    "is_ascii_alphabetic",
    "is_ascii_alphanumeric",
    "is_ascii_control",
    "is_ascii_digit",
    "is_ascii_graphic",
    "is_ascii_hexdigit",
    "is_ascii_lowercase",
    "is_ascii_punctuation",
    "is_ascii_uppercase",
    "is_ascii_whitespace",
    "is_digit",
    "is_disjoint",
    "is_empty",
    "is_err",
    "is_err_and",
    "is_finite",
    "is_infinite",
    "is_lowercase",
    "is_nan",
    "is_none",
    "is_numeric",
    "is_ok",
    "is_ok_and",
    "is_permutation_of",
    "is_power_of_two",
    "is_sign_negative",
    "is_sign_positive",
    "is_some",
    "is_some_and",
    "is_sorted",
    "is_subset",
    "is_superset",
    "is_uppercase",
    "is_whitespace",
    "is_xid_continue",
    "is_xid_start",
    "isqrt",
    "iter",
    "join",
    "join_path",
    "keys",
    "last",
    "last_index_of",
    "lcm",
    "leading_zeros",
    "len",
    "lines",
    "ln",
    "ln_1p",
    "log",
    "log10",
    "log2",
    "map",
    "map_err",
    "map_or",
    "map_or_else",
    "map_values",
    "map_while",
    "max",
    "max_by",
    "max_by_key",
    "max_key",
    "merge",
    "min",
    "min_by",
    "min_by_key",
    "min_key",
    "mul",
    "mul_add",
    "nth",
    "ok",
    "ok_or",
    "ok_or_else",
    "or",
    "or_else",
    "pad_end",
    "pad_start",
    "parent",
    "par_filter",
    "par_map",
    "par_reduce",
    "partition",
    "peek",
    "pop",
    "pop_back",
    "pop_front",
    "position",
    "pow",
    "powi",
    "product",
    "push",
    "push_back",
    "push_char",
    "push_front",
    "range",
    "range_inclusive",
    "reachable",
    "recip",
    "reduce",
    "relu",
    "rem_euclid",
    "remove",
    "remove_at",
    "repeat",
    "replace",
    "replacen",
    "retain",
    "rev",
    "reverse",
    "rfind",
    "roll2d",
    "rotate_left",
    "rotate_right",
    "round",
    "rposition",
    "rsplit",
    "rsplit_once",
    "saturating_add",
    "saturating_mul",
    "saturating_sub",
    "scale",
    "scan",
    "second_derivative",
    "select",
    "set",
    "shift",
    "shift2d",
    "signum",
    "sin",
    "sinh",
    "skip",
    "skip_while",
    "slice",
    "sort_by",
    "sort_by_key",
    "sorted",
    "sorted_desc",
    "split",
    "split_at",
    "split_once",
    "split_whitespace",
    "splitn",
    "sqrt",
    "starts_with",
    "stencil2d",
    "step_by",
    "stop_gradient",
    "strip_prefix",
    "strip_suffix",
    "sub",
    "substring",
    "sum",
    "swap",
    "swap_bytes",
    "symmetric_difference",
    "take",
    "take_while",
    "tan",
    "tanh",
    "then",
    "to_array",
    "to_bf16",
    "to_bits",
    "to_char",
    "to_degrees",
    "to_deque",
    "to_digit",
    "to_f16",
    "to_f32",
    "to_f64",
    "to_f64_round",
    "to_fixed",
    "to_i128",
    "to_i16",
    "to_i32",
    "to_i8",
    "to_int",
    "to_int_round",
    "to_lower",
    "to_map",
    "to_max_heap",
    "to_max_heap_by_key",
    "to_min_heap",
    "to_min_heap_by_key",
    "to_radians",
    "to_sorted_map",
    "to_sorted_set",
    "to_string",
    "to_string_radix",
    "to_u128",
    "to_u16",
    "to_u32",
    "to_u64",
    "to_u8",
    "to_upper",
    "top_k",
    "top_k_by_key",
    "total_cmp",
    "trailing_zeros",
    "transpose",
    "trim",
    "trim_end",
    "trim_end_matches",
    "trim_matches",
    "trim_start",
    "trim_start_matches",
    "trunc",
    "try_collect",
    "try_fold",
    "try_for_each",
    "union",
    "unique",
    "unique_by_key",
    "unwrap",
    "unwrap_err",
    "unwrap_or",
    "unwrap_or_default",
    "unwrap_or_else",
    "unzip",
    "update",
    "upsert",
    "value_and_grad",
    "values",
    "windows",
    "with",
    "with_bit",
    "wrapping_add",
    "wrapping_mul",
    "wrapping_neg",
    "wrapping_sub",
    "xor",
    "zip",
];

/// Bulk `Array[F64]` methods (ADR 0090); `Array[Bool].select` picks elements.
const BULK: [&str; 10] = [
    "add",
    "sub",
    "mul",
    "div",
    "scale",
    "add_scaled",
    "shift",
    "shift2d",
    "roll2d",
    "stencil2d",
];

/// Receiver methods of `Soa[T]` (ADR 0109). Soa is not a prelude type of
/// Edition 2026, so these stay out of the compatibility snapshot.
pub const SOA_METHODS: &[&str] = &["get", "is_empty", "iter", "len", "pop", "push", "to_array"];

/// Methods of the zero-copy views `Slice[T]` and `StrView` and the ones that
/// make them (ADR 0252). The views are not prelude types of Edition 2026, so
/// these stay out of the compatibility snapshot.
pub const VIEW_METHODS: &[&str] = &[
    "as_slice",
    "as_view",
    "byte_len",
    "chars",
    "contains",
    "ends_with",
    "find",
    "first",
    "get",
    "index_of",
    "is_empty",
    "iter",
    "last",
    "len",
    "lines",
    "rfind",
    "rsplit_once",
    "slice",
    "split",
    "split_at",
    "split_once",
    "split_whitespace",
    "starts_with",
    "strip_prefix",
    "strip_suffix",
    "to_array",
    "to_f64",
    "to_int",
    "to_string",
    "trim",
    "trim_end",
    "trim_start",
    "view",
];

/// `StrView` methods whose argument is a pattern: a `String`, a `StrView` or
/// a `Char` (ADR 0252). The prelude signature names `String`; the checker
/// widens it.
pub const VIEW_PATTERN_METHODS: &[&str] = &[
    "contains",
    "ends_with",
    "find",
    "rfind",
    "rsplit_once",
    "split",
    "split_once",
    "starts_with",
    "strip_prefix",
    "strip_suffix",
];

/// Parameter and result types of a view method (ADR 0252): `as_slice` and
/// `view` on an `Array[T]`, `as_view` and `view` on a `String`, and the
/// read-only methods of `Slice[T]` and `StrView`.
fn view_signature(ty: &Ty, name: &str) -> Option<(Vec<Ty>, Ty)> {
    let tuple = |a: Ty, b: Ty| Ty::Named(shiki_syntax::TUPLE.into(), vec![a, b]);
    let option = |t: Ty| Ty::Option(Box::new(t));
    Some(match (ty, name) {
        (Array(t) | Ty::Slice(t), "as_slice") | (Array(t), "as_view") => {
            (vec![], Ty::Slice(t.clone()))
        }
        (Array(t) | Ty::Slice(t), "view") => (vec![Int, Int], Ty::Slice(t.clone())),
        (Ty::String | Ty::StrView, "as_view") => (vec![], Ty::StrView),
        (Ty::String | Ty::StrView, "view") => (vec![Int, Int], Ty::StrView),
        (Ty::Slice(_) | Ty::StrView, "len") => (vec![], Int),
        (Ty::Slice(_) | Ty::StrView, "is_empty") => (vec![], Bool),
        (Ty::Slice(t), "get") => (vec![Int], option(*t.clone())),
        (Ty::Slice(t), "first" | "last") => (vec![], option(*t.clone())),
        (Ty::Slice(_), "slice") => (vec![Int, Int], option(ty.clone())),
        (Ty::Slice(_), "split_at") => (vec![Int], tuple(ty.clone(), ty.clone())),
        (Ty::Slice(t), "contains") => (vec![*t.clone()], Bool),
        (Ty::Slice(t), "index_of") => (vec![*t.clone()], option(Int)),
        (Ty::Slice(_), "starts_with" | "ends_with") => (vec![ty.clone()], Bool),
        (Ty::Slice(t), "iter") => (vec![], Iterator(t.clone())),
        (Ty::Slice(t), "to_array") => (vec![], Array(t.clone())),
        (Ty::StrView, "byte_len") => (vec![], Int),
        (Ty::StrView, "get") => (vec![Int], option(Ty::Char)),
        (Ty::StrView, "slice") => (vec![Int, Int], option(Ty::StrView)),
        (Ty::StrView, "trim" | "trim_start" | "trim_end") => (vec![], Ty::StrView),
        (Ty::StrView, "starts_with" | "ends_with" | "contains") => (vec![Ty::String], Bool),
        (Ty::StrView, "find" | "rfind") => (vec![Ty::String], option(Int)),
        (Ty::StrView, "strip_prefix" | "strip_suffix") => (vec![Ty::String], option(Ty::StrView)),
        (Ty::StrView, "split_once" | "rsplit_once") => {
            (vec![Ty::String], option(tuple(Ty::StrView, Ty::StrView)))
        }
        (Ty::StrView, "split") => (vec![Ty::String], Array(Box::new(Ty::StrView))),
        (Ty::StrView, "split_whitespace" | "lines") => (vec![], Array(Box::new(Ty::StrView))),
        (Ty::StrView, "chars") => (vec![], Iterator(Box::new(Ty::Char))),
        (Ty::StrView, "to_string") => (vec![], Ty::String),
        (Ty::StrView, "to_int") => (vec![], option(Int)),
        (Ty::StrView, "to_f64") => (vec![], option(Ty::F64)),
        _ => return None,
    })
}

pub fn signatures() -> std::collections::BTreeMap<String, String> {
    let param = |s: &str| Box::new(Ty::Param(s.into()));
    let mut api = std::collections::BTreeMap::new();
    for constant in ["F64.PI", "F64.E"] {
        api.insert(constant.into(), "F64".into());
    }
    for (ty, limit) in FLOAT_LIMITS
        .iter()
        .flat_map(|limit| ["F64", "F32"].map(|ty| (ty, limit)))
    {
        api.insert(format!("{ty}.{limit}"), ty.into());
    }
    api.insert(
        "Char.from_int".into(),
        Ty::pure_fn(vec![Int], Box::new(Ty::Option(Box::new(Ty::Char)))).to_string(),
    );
    for (name, signature) in statics(|n| Ty::Param(n.into())) {
        api.insert(name.into(), signature.to_string());
    }
    // Cell[T] (ADR 0148): every operation performs State.
    let state = |params: Vec<Ty>, result: Ty| {
        let row = shiki_syntax::EffectRow {
            labels: ["State".to_owned()].into(),
            ..Default::default()
        };
        Ty::Function(params, Box::new(result), row).to_string()
    };
    let cell = Ty::Shared("Cell", param("T"));
    api.insert(
        "Cell.new".into(),
        state(vec![Ty::Param("T".into())], cell.clone()),
    );
    for (name, params, result) in [
        ("get", vec![], Ty::Param("T".into())),
        ("set", vec![Ty::Param("T".into())], Ty::Unit),
        (
            "replace",
            vec![Ty::Param("T".into())],
            Ty::Param("T".into()),
        ),
        (
            "update",
            vec![Ty::pure_fn(vec![Ty::Param("T".into())], param("T"))],
            Ty::Unit,
        ),
    ] {
        api.insert(format!("{cell}.{name}"), state(params, result));
    }
    let widths = || {
        Width::ALL
            .iter()
            .copied()
            .map(Ty::Fixed)
            .chain([Dtype::F16, Dtype::BF16, Dtype::F32].map(Ty::Narrow))
    };
    for ty in [
        Int,
        Ty::String,
        Ty::Char,
        Ty::F64,
        Ty::Bool,
        Ty::Option(param("T")),
        Ty::Result(param("T"), param("E")),
        Array(param("T")),
        Map(param("K"), param("V")),
        Set(param("K")),
        Ty::EnumSet(param("E")),
        Ty::EnumMap(param("E"), param("T")),
        Ty::Deque(param("T")),
        Ty::BinaryHeap(param("T")),
        Iterator(param("T")),
    ]
    .into_iter()
    .chain(widths())
    {
        for name in METHODS {
            if let Some(mut method) = signature(&ty, name, |n| Ty::Param(n.into())) {
                // The table lists eager callbacks without their effect row.
                if *name == "group_by" {
                    method = without_effects(method);
                }
                api.insert(format!("{ty}.{name}"), method.to_string());
            }
        }
    }
    let z = Ty::Numeric(Numeric::Complex(None));
    for name in COMPLEX_METHODS {
        let sig = signature(&z, name, |_| unreachable!()).expect("complex signature");
        api.insert(format!("{z}.{name}"), sig.to_string());
    }
    for name in COMPLEX_STATICS {
        let count = match *name {
            "from_polar" => 2,
            "from_real" | "from_imag" => 1,
            _ => 0,
        };
        api.insert(
            format!("Complex.{name}"),
            Ty::pure_fn(vec![Ty::F64; count], Box::new(z.clone())).to_string(),
        );
    }
    for element in [Ty::F64, Ty::Numeric(Numeric::Complex(None))] {
        let array = Array(Box::new(element));
        for name in [
            "fft",
            "ifft",
            "grad",
            "hvp",
            "value_and_grad",
            "coordinates",
        ]
        .into_iter()
        .chain(BULK)
        {
            if let Some(method) = signature(&array, name, |_| unreachable!()) {
                api.insert(format!("{array}.{name}"), method.to_string());
            }
        }
    }
    // Shape-dependent overloads use a concrete vector and multi-column RHS.
    for dt in Dtype::ALL {
        for (name, rows, rhs) in [("solve", 2, vec![2]), ("least_squares", 3, vec![3, 2])] {
            let a = Ty::Numeric(Numeric::Tensor(dt, vec![rows, 2]));
            let b = Ty::Numeric(Numeric::Tensor(dt, rhs));
            let result = linear_system(&a, name, &b).unwrap();
            api.insert(
                format!("{a}.{name}"),
                Ty::pure_fn(vec![b], Box::new(result)).to_string(),
            );
        }
    }
    for dtype in Dtype::ALL {
        let tensor = Ty::Numeric(Numeric::Tensor(dtype, vec![2, 3]));
        for name in [
            "grad",
            "hvp",
            "value_and_grad",
            "stop_gradient",
            "add_bias",
            "relu",
            "tanh",
        ] {
            let method = signature(&tensor, name, |_| unreachable!()).unwrap();
            api.insert(format!("{tensor}.{name}"), method.to_string());
        }
    }
    let pairs = Iterator(Box::new(Ty::Named(
        shiki_syntax::TUPLE.into(),
        vec![*param("K"), *param("V")],
    )));
    for name in ["to_map", "to_sorted_map"] {
        api.insert(
            format!("{pairs}.{name}"),
            signature(&pairs, name, |_| unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    let nested = [
        Array(Box::new(Array(param("T")))),
        Iterator(Box::new(Array(param("T")))),
        Iterator(Box::new(Iterator(param("T")))),
        Iterator(Box::new(Ty::Option(param("T")))),
        Iterator(Box::new(Ty::Result(param("T"), param("E")))),
    ];
    for receiver in nested {
        api.insert(
            format!("{receiver}.flatten"),
            signature(&receiver, "flatten", |_| unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    for receiver in [
        Ty::Option(Box::new(Ty::Result(param("T"), param("E")))),
        Ty::Result(Box::new(Ty::Option(param("T"))), param("E")),
    ] {
        api.insert(
            format!("{receiver}.transpose"),
            signature(&receiver, "transpose", |_| unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    for receiver in [
        Iterator(Box::new(Ty::Result(param("T"), param("E")))),
        Iterator(Box::new(Ty::Option(param("T")))),
    ] {
        api.insert(
            format!("{receiver}.try_collect"),
            signature(&receiver, "try_collect", |_| unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    api.insert(
        format!("{pairs}.unzip"),
        signature(&pairs, "unzip", |_| unreachable!())
            .unwrap()
            .to_string(),
    );
    for text in [Ty::Char, Ty::String] {
        let iter = Iterator(Box::new(text));
        api.insert(
            format!("{iter}.collect_string"),
            signature(&iter, "collect_string", |_| unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    let mask = Array(Box::new(Bool));
    api.insert(
        format!("{mask}.select"),
        signature(&mask, "select", |_| unreachable!())
            .unwrap()
            .to_string(),
    );
    let strings = Array(Box::new(Ty::String));
    api.insert(
        format!("{strings}.join"),
        signature(&strings, "join", |_| unreachable!())
            .unwrap()
            .to_string(),
    );
    for element in [Int, Ty::F64, Ty::Char, Ty::Bool, Ty::String]
        .into_iter()
        .chain(widths())
    {
        let iter = Iterator(Box::new(element.clone()));
        for op in ["min", "max", "sum", "product"] {
            if let Some(method) = signature(&iter, op, |_| unreachable!()) {
                api.insert(format!("{iter}.{op}"), method.to_string());
            }
        }
        let array = Array(Box::new(element));
        for name in ["sorted", "is_sorted"] {
            api.insert(
                format!("{array}.{name}"),
                signature(&array, name, |_| unreachable!())
                    .unwrap()
                    .to_string(),
            );
        }
    }
    api
}

fn without_effects(ty: Ty) -> Ty {
    match ty {
        Ty::Function(params, result, _) => {
            Ty::pure_fn(params.into_iter().map(without_effects).collect(), result)
        }
        other => other,
    }
}

/// Named limits of `F64` and `F32` (ADR 0115), as `F64.MAX`.
pub const FLOAT_LIMITS: [&str; 7] = [
    "MAX",
    "MIN",
    "MIN_POSITIVE",
    "EPSILON",
    "INFINITY",
    "NEG_INFINITY",
    "NAN",
];

/// Built-in static functions of prelude types (ADR 0115). `fresh` makes
/// each type parameter; a callback is pure here and effect-polymorphic in
/// the checker, as for the receiver methods.
pub(crate) fn statics(mut fresh: impl FnMut(&str) -> Ty) -> Vec<(&'static str, Ty)> {
    let t = fresh("T");
    vec![
        (
            "Array.filled",
            Ty::pure_fn(vec![Int, t.clone()], Box::new(Array(Box::new(t.clone())))),
        ),
        (
            "Array.from_fn",
            Ty::pure_fn(
                vec![Int, Ty::pure_fn(vec![Int], Box::new(t.clone()))],
                Box::new(Array(Box::new(t.clone()))),
            ),
        ),
        (
            "Array.with_capacity",
            Ty::pure_fn(vec![Int], Box::new(Array(Box::new(t)))),
        ),
        (
            "String.with_capacity",
            Ty::pure_fn(vec![Int], Box::new(Ty::String)),
        ),
        (
            "Int.parse_radix",
            Ty::pure_fn(vec![Ty::String, Int], Box::new(Ty::Option(Box::new(Int)))),
        ),
        (
            "F64.from_bits",
            Ty::pure_fn(vec![Ty::Fixed(Width::U64)], Box::new(Ty::F64)),
        ),
    ]
}

/// A full-column-rank M×N system maps M or M×P to N or N×P.
/// The result never has more elements than the right-hand side.
pub(crate) fn linear_system(a: &Ty, name: &str, b: &Ty) -> Option<Ty> {
    let (dt, shape) = a.shape()?;
    let (right_dt, mut rhs) = b.shape()?;
    let [m, n] = shape.as_slice() else {
        return None;
    };
    let valid = match name {
        "solve" => m == n,
        "least_squares" => m == n || matches!((m,n), (Ty::Nat(x),Ty::Nat(y)) if x>=y),
        _ => false,
    };
    if !valid || dt != right_dt || !matches!(rhs.len(), 1 | 2) || &rhs[0] != m {
        return None;
    }
    rhs[0] = n.clone();
    Some(Ty::Result(
        Box::new(Ty::tensor(dt, rhs)),
        Box::new(Ty::String),
    ))
}

/// Replacement factors never contain more elements per tensor than the
/// receiver. A rectangular thin SVD requires a statically known min(M,N).
pub(crate) fn factorization(a: &Ty, name: &str) -> Option<Ty> {
    let (dt, shape) = a.shape()?;
    let [m, n] = shape.as_slice() else {
        return None;
    };
    let tuple = |items| Ty::Named(shiki_syntax::TUPLE.into(), items);
    let vector = |k: &Ty| Ty::tensor(dt, vec![k.clone()]);
    let output = match name {
        "svd" => {
            let k = match (m, n) {
                (Ty::Nat(x), Ty::Nat(y)) => Ty::Nat(*x.min(y)),
                _ if m == n => m.clone(),
                _ => return None,
            };
            tuple(vec![
                Ty::tensor(dt, vec![m.clone(), k.clone()]),
                vector(&k),
                Ty::tensor(dt, vec![k, n.clone()]),
            ])
        }
        _ if m != n => return None,
        "inverse" | "cholesky" => a.clone(),
        "determinant" => Ty::F64,
        "lu" => tuple(vec![a.clone(); 3]),
        "eigh" => tuple(vec![vector(n), a.clone()]),
        _ => return None,
    };
    Some(Ty::Result(Box::new(output), Box::new(Ty::String)))
}

pub(crate) fn signature(ty: &Ty, name: &str, mut fresh: impl FnMut(&str) -> Ty) -> Option<Ty> {
    let (params, result) = match (ty, name) {
        (Ty::Numeric(Numeric::Complex(None)), op) if COMPLEX_METHODS.contains(&op) => match op {
            "pow" => (vec![ty.clone()], ty.clone()),
            "pow_real" | "scale" => (vec![Ty::F64], ty.clone()),
            "approx_eq" => (vec![ty.clone(), Ty::F64, Ty::F64], Bool),
            "norm_sq" => (vec![], Ty::F64),
            "to_polar" => (
                vec![],
                Ty::Named(shiki_syntax::TUPLE.into(), vec![Ty::F64; 2]),
            ),
            _ => (vec![], ty.clone()),
        },
        (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "with_data") => {
            (vec![Array(Box::new(Ty::F64))], ty.clone())
        }
        (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "as_slice") => {
            (vec![], Ty::Slice(Box::new(Ty::F64)))
        }
        (Int, "abs") => (vec![], Int),
        // The next comparison of an equal `cmp` (ADR 0359).
        (Int, "then") => (vec![Int], Int),
        (Int, "min" | "max" | "pow") => (vec![Int], Int),
        (Ty::F64, "to_int") => (vec![], Ty::Option(Box::new(Int))),
        (
            Ty::F64,
            "floor" | "ceil" | "round" | "trunc" | "tan" | "asin" | "acos" | "atan" | "sinh"
            | "cosh" | "log2" | "log10" | "signum" | "cbrt",
        ) => (vec![], Ty::F64),
        (Ty::Narrow(_) | Ty::F64, "is_nan" | "is_infinite") => (vec![], Bool),
        (Ty::F64, "to_bits") => (vec![], Ty::Fixed(Width::U64)),
        (Ty::F64, "min" | "max" | "pow" | "atan2" | "hypot") => (vec![Ty::F64], Ty::F64),
        // F64 and Int additions (ADR 0137).
        (
            Ty::F64,
            "fract" | "recip" | "to_degrees" | "to_radians" | "exp2" | "ln_1p" | "exp_m1" | "asinh"
            | "acosh" | "atanh",
        ) => (vec![], Ty::F64),
        (Ty::F64, "log" | "copysign") => (vec![Ty::F64], Ty::F64),
        (Ty::F64, "mul_add") => (vec![Ty::F64, Ty::F64], Ty::F64),
        (Ty::F64, "is_sign_negative" | "is_sign_positive") => (vec![], Bool),
        (Int, "isqrt" | "ilog2" | "ilog10") => (vec![], Ty::Option(Box::new(Int))),
        (Int, "abs_diff") => (vec![Int], Ty::Option(Box::new(Int))),
        (Int, "gcd") => (vec![Int], Ty::Option(Box::new(Int))),
        (Int, "lcm") => (vec![Int], Ty::Option(Box::new(Int))),
        (Int, "is_power_of_two") => (vec![], Bool),
        (Ty::F64, "clamp") => (vec![Ty::F64, Ty::F64], Ty::F64),
        (Ty::F64, "powi") => (vec![Int], Ty::F64),
        (Int | Ty::F64, "format") => (vec![Ty::String], Ty::Option(Box::new(Ty::String))),
        (Ty::String, "to_upper" | "to_lower") => (vec![], Ty::String),
        (Ty::String, "chars") => (vec![], Iterator(Box::new(Ty::Char))),
        (Ty::String, "split_whitespace") => (vec![], Array(Box::new(Ty::String))),
        (Ty::String, "replace") => (vec![Ty::String, Ty::String], Ty::String),
        (Ty::String, "substring") => (vec![Int, Int], Ty::Option(Box::new(Ty::String))),
        (Ty::String, "repeat") => (vec![Int], Ty::String),
        (Ty::String, "push_char") => (vec![Ty::Char], Ty::String),
        (Ty::String, "pad_start" | "pad_end") => (vec![Int, Ty::String], Ty::String),
        (Ty::String, "find") => (vec![Ty::String], Ty::Option(Box::new(Int))),
        (Int, "to_f64_round") => (vec![Ty::String], Ty::F64),
        (Ty::F64, "to_int_round") => (vec![Ty::String], Int),
        (Ty::String, "lines") => (vec![], Array(Box::new(Ty::String))),
        (Ty::String, "file_name" | "parent") => (vec![], Ty::Option(Box::new(Ty::String))),
        (Ty::String, "join_path") => (vec![Ty::String], Ty::Option(Box::new(Ty::String))),
        (Ty::String, "to_f64") => (vec![], Ty::Option(Box::new(Ty::F64))),
        (Ty::F64, "to_fixed") => (vec![Int], Ty::Option(Box::new(Ty::String))),
        (Ty::Narrow(_) | Ty::F64, "is_finite") => (vec![], Bool),
        (Ty::Narrow(_) | Ty::F64, "total_cmp") => (vec![ty.clone()], Int),
        // The order of `sorted` (ADR 0091): every NaN is equal and comes last.
        (Ty::Narrow(_) | Ty::F64, "cmp") => (vec![ty.clone()], Int),
        (Ty::Narrow(_) | Ty::Fixed(_), "to_f64") => (vec![], Ty::F64),
        (Ty::F64, op) if let Some(dt) = Dtype::conversion(op) => (vec![], Ty::Narrow(dt)),
        (Int | Ty::String, op) if let Some(w) = Width::conversion(op) => {
            (vec![], Ty::Option(Box::new(Ty::Fixed(w))))
        }
        (Ty::Fixed(_), "to_int") => (vec![], Ty::Option(Box::new(Int))),
        (Ty::F64, "sqrt" | "abs" | "sin" | "cos" | "exp" | "ln" | "tanh" | "stop_gradient")
        | (Int, "to_f64") => (vec![], Ty::F64),
        (Ty::Shape(dt, shape), "add_bias") if shape.len() == 2 => {
            (vec![Ty::tensor(*dt, vec![shape[1].clone()])], ty.clone())
        }
        (Ty::Numeric(Numeric::Tensor(dt, shape)), "add_bias") if shape.len() == 2 => (
            vec![Ty::Numeric(Numeric::Tensor(*dt, vec![shape[1]]))],
            ty.clone(),
        ),
        (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "stop_gradient" | "tanh" | "relu") => {
            (vec![], ty.clone())
        }
        // Elementwise with a pure F64 callback, also inside grad (ADR 0165).
        (Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..), "map") => (
            vec![Ty::pure_fn(vec![Ty::F64], Box::new(Ty::F64))],
            ty.clone(),
        ),
        (_, "grad" | "value_and_grad" | "hvp") | (Ty::F64, "second_derivative")
            if matches!(
                ty,
                Ty::F64 | Ty::Numeric(Numeric::Tensor(..)) | Ty::Shape(..)
            ) || matches!(ty, Array(t) if **t == Ty::F64) =>
        {
            let loss = Ty::pure_fn(vec![ty.clone()], Box::new(Ty::F64));
            let result = if name != "value_and_grad" {
                ty.clone()
            } else {
                Ty::Named(shiki_syntax::TUPLE.into(), vec![Ty::F64, ty.clone()])
            };
            (
                if name == "hvp" {
                    vec![loss, ty.clone()]
                } else {
                    vec![loss]
                },
                Ty::Result(Box::new(result), Box::new(Ty::String)),
            )
        }
        (Int | Ty::Fixed(_) | Ty::Narrow(_) | Bool | Ty::Char | Ty::F64, "to_string") => {
            (vec![], Ty::String)
        }
        (Array(t), "coordinates")
            if matches!(t.as_ref(), Ty::F64 | Ty::Numeric(Numeric::Quantity(_))) =>
        {
            (
                vec![],
                Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![Ty::String, Array(Box::new(Ty::F64))],
                ),
            )
        }
        (Array(t), "window")
            if matches!(
                t.as_ref(),
                Ty::Narrow(Dtype::F32)
                    | Ty::F64
                    | Ty::Numeric(Numeric::Quantity(_) | Numeric::Complex(_))
            ) =>
        {
            (
                vec![Ty::String],
                Ty::Result(Box::new(ty.clone()), Box::new(Ty::String)),
            )
        }
        (Array(t), "fft" | "ifft" | "rfft") => {
            let unit = match t.as_ref() {
                Ty::Numeric(Numeric::Complex(dim)) if name != "rfft" => *dim,
                Ty::Numeric(Numeric::Quantity(dim)) if name != "ifft" => Some(*dim),
                Ty::Narrow(Dtype::F32) | Ty::F64 if name != "ifft" => None,
                _ => return None,
            };
            let output = Array(Box::new(Ty::Numeric(Numeric::Complex(unit))));
            (vec![], Ty::Result(Box::new(output), Box::new(Ty::String)))
        }
        (Array(t), "join") if matches!(**t, Ty::String | Ty::Char | Int | Ty::F64 | Bool) => {
            (vec![Ty::String], Ty::String)
        }
        (Ty::Option(t) | Ty::Result(t, _), "map" | "and_then") => {
            let output = Box::new(fresh("U"));
            let container = match ty {
                Ty::Result(_, err) => Ty::Result(output.clone(), err.clone()),
                _ => Ty::Option(output.clone()),
            };
            let callback_result = if name == "and_then" {
                Box::new(container.clone())
            } else {
                output
            };
            (
                vec![Ty::pure_fn(vec![*t.clone()], callback_result)],
                container,
            )
        }
        (Ty::Option(t), "filter") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))],
            ty.clone(),
        ),
        (Ty::Option(_), "or_else") => (vec![Ty::pure_fn(vec![], Box::new(ty.clone()))], ty.clone()),
        (Ty::Option(t), "unwrap_or_else") => (vec![Ty::pure_fn(vec![], t.clone())], *t.clone()),
        (Ty::Result(t, err), "unwrap_or_else") => {
            (vec![Ty::pure_fn(vec![*err.clone()], t.clone())], *t.clone())
        }
        (Ty::Result(t, _), "ok") | (Ty::Result(_, t), "err") => (vec![], Ty::Option(t.clone())),
        (Ty::Option(t) | Ty::Result(t, _), "unwrap") => (vec![], *t.clone()),
        (Ty::Option(t) | Ty::Result(t, _), "expect") => (vec![Ty::String], *t.clone()),
        (Ty::Option(t), "ok_or") => {
            let error = fresh("U");
            (vec![error.clone()], Ty::Result(t.clone(), Box::new(error)))
        }
        // Option and Result combinators (ADR 0137).
        (Ty::Option(t) | Ty::Result(t, _), "map_or") => {
            let output = fresh("U");
            (
                vec![
                    output.clone(),
                    Ty::pure_fn(vec![*t.clone()], Box::new(output.clone())),
                ],
                output,
            )
        }
        (Ty::Option(t), "is_some_and") | (Ty::Result(t, _), "is_ok_and") => {
            (vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))], Bool)
        }
        (Ty::Result(_, e), "is_err_and") => {
            (vec![Ty::pure_fn(vec![*e.clone()], Box::new(Bool))], Bool)
        }
        (Ty::Option(t), "ok_or_else") => {
            let error = fresh("U");
            (
                vec![Ty::pure_fn(vec![], Box::new(error.clone()))],
                Ty::Result(t.clone(), Box::new(error)),
            )
        }
        (Ty::Result(_, e), "unwrap_err") => (vec![], *e.clone()),
        (Ty::Option(_), "xor") => (vec![ty.clone()], ty.clone()),
        (Ty::Option(t), "zip") => {
            let other = fresh("U");
            (
                vec![Ty::Option(Box::new(other.clone()))],
                Ty::Option(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![*t.clone(), other],
                ))),
            )
        }
        (Ty::Option(t), "flatten") if matches!(**t, Ty::Option(_)) => (vec![], *t.clone()),
        // More Option, Result, Iterator, Array, Map and String methods (ADR 0143).
        (Ty::Option(_), "or") => (vec![ty.clone()], ty.clone()),
        (Ty::Option(t) | Ty::Result(t, _), "iter") => (vec![], Iterator(t.clone())),
        (Ty::Result(t, _), "or") => {
            let other = Ty::Result(t.clone(), Box::new(fresh("U")));
            (vec![other.clone()], other)
        }
        (Ty::Result(t, e), "or_else") => {
            let other = Ty::Result(t.clone(), Box::new(fresh("U")));
            (
                vec![Ty::pure_fn(vec![*e.clone()], Box::new(other.clone()))],
                other,
            )
        }
        (Ty::Result(t, e), "flatten") if matches!(&**t, Ty::Result(_, inner) if inner == e) => {
            (vec![], *t.clone())
        }
        // Option and Result combinators (#446).
        (Ty::Option(t), "transpose") if let Ty::Result(ok, err) = t.as_ref() => (
            vec![],
            Ty::Result(Box::new(Ty::Option(ok.clone())), err.clone()),
        ),
        (Ty::Result(t, err), "transpose") if let Ty::Option(inner) = t.as_ref() => (
            vec![],
            Ty::Option(Box::new(Ty::Result(inner.clone(), err.clone()))),
        ),
        (Ty::Option(t), "map_or_else") => {
            let output = fresh("U");
            (
                vec![
                    Ty::pure_fn(vec![], Box::new(output.clone())),
                    Ty::pure_fn(vec![*t.clone()], Box::new(output.clone())),
                ],
                output,
            )
        }
        (Ty::Result(t, e), "map_or_else") => {
            let output = fresh("U");
            (
                vec![
                    Ty::pure_fn(vec![*e.clone()], Box::new(output.clone())),
                    Ty::pure_fn(vec![*t.clone()], Box::new(output.clone())),
                ],
                output,
            )
        }
        (Ty::Option(t) | Ty::Result(t, _), "unwrap_or_default") => (vec![], *t.clone()),
        (Ty::Option(_), "and") => {
            let other = Ty::Option(Box::new(fresh("U")));
            (vec![other.clone()], other)
        }
        (Ty::Result(_, e), "and") => {
            let other = Ty::Result(Box::new(fresh("U")), e.clone());
            (vec![other.clone()], other)
        }
        (Ty::Result(_, e), "expect_err") => (vec![Ty::String], *e.clone()),
        (Iterator(t), "map_while") => {
            let u = fresh("U");
            (
                vec![Ty::pure_fn(
                    vec![*t.clone()],
                    Box::new(Ty::Option(Box::new(u.clone()))),
                )],
                Iterator(Box::new(u)),
            )
        }
        (Iterator(t), "counts") => (vec![], Map(t.clone(), Box::new(Int))),
        (Array(t), "par_map") => {
            let u = Box::new(fresh("U"));
            (vec![Ty::pure_fn(vec![*t.clone()], u.clone())], Array(u))
        }
        (Array(t), "par_reduce") => (
            vec![
                *t.clone(),
                Ty::pure_fn(vec![*t.clone(), *t.clone()], t.clone()),
            ],
            *t.clone(),
        ),
        (Array(t), "par_filter" | "retain") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))],
            ty.clone(),
        ),
        (Array(_), "starts_with" | "ends_with") => (vec![ty.clone()], Bool),
        (Array(t), "last_index_of") => (vec![*t.clone()], Ty::Option(Box::new(Int))),
        (Array(_), "chunks_exact") => (vec![Int], Array(Box::new(ty.clone()))),
        (Array(t), "set") => (vec![Int, *t.clone()], ty.clone()),
        (Array(t), "dedup_by_key" | "unique_by_key") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(fresh("G")))],
            ty.clone(),
        ),
        (Map(_, v), "contains_value") => (vec![*v.clone()], Bool),
        (Ty::String, "char_indices" | "char_byte_indices") => (
            vec![],
            Iterator(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![Int, Ty::Char],
            ))),
        ),
        (Ty::String, "rsplit") => (vec![Ty::String], Array(Box::new(Ty::String))),
        (Ty::String, "count") => (vec![Ty::String], Int),
        (Ty::String, "trim_start_matches" | "trim_end_matches") => (vec![Ty::String], Ty::String),
        (Ty::Fixed(_), op) if let Some(w) = Width::conversion(op) => {
            (vec![], Ty::Option(Box::new(Ty::Fixed(w))))
        }
        (Ty::Result(t, e), "map_err") => {
            let error = Box::new(fresh("U"));
            (
                vec![Ty::pure_fn(vec![*e.clone()], error.clone())],
                Ty::Result(t.clone(), error),
            )
        }
        (Ty::String, "len" | "byte_len") => (vec![], Int),
        (Ty::String, "get") => (vec![Int], Ty::Option(Box::new(Ty::Char))),
        (Ty::String, "starts_with" | "ends_with" | "contains") => (vec![Ty::String], Bool),
        (Ty::String, "trim" | "trim_start" | "trim_end" | "reverse") => (vec![], Ty::String),
        (Ty::String, "trim_matches") => (vec![Ty::String], Ty::String),
        (Ty::String, "strip_prefix" | "strip_suffix") => {
            (vec![Ty::String], Ty::Option(Box::new(Ty::String)))
        }
        (Ty::String, "split_once" | "rsplit_once") => (
            vec![Ty::String],
            Ty::Option(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![Ty::String, Ty::String],
            ))),
        ),
        (Ty::String, "rfind") => (vec![Ty::String], Ty::Option(Box::new(Int))),
        (Ty::String, "splitn") => (vec![Int, Ty::String], Array(Box::new(Ty::String))),
        (Ty::String, "replacen") => (vec![Ty::String, Ty::String, Int], Ty::String),
        (Ty::String, "eq_ignore_case") => (vec![Ty::String], Bool),
        (Ty::String | Ty::Char, "is_ascii") => (vec![], Bool),
        (
            Ty::Char,
            "is_alphabetic"
            | "is_alphanumeric"
            | "is_whitespace"
            | "is_xid_continue"
            | "is_xid_start"
            | "is_uppercase"
            | "is_lowercase"
            | "is_numeric"
            | "is_ascii_alphabetic"
            | "is_ascii_alphanumeric"
            | "is_ascii_digit"
            | "is_ascii_whitespace"
            | "is_ascii_uppercase"
            | "is_ascii_lowercase"
            | "is_ascii_hexdigit"
            | "is_ascii_control"
            | "is_ascii_graphic"
            | "is_ascii_punctuation",
        ) => (vec![], Bool),
        (Ty::Char, "is_digit") => (vec![Int], Bool),
        (Ty::Char, "to_digit") => (vec![Int], Ty::Option(Box::new(Int))),
        (Ty::Char, "to_upper" | "to_lower") => (vec![], Ty::String),
        (Ty::Char, "to_int") => (vec![], Int),
        (Ty::String, "split") => (vec![Ty::String], Array(Box::new(Ty::String))),
        (Ty::String, "to_int") => (vec![], Ty::Option(Box::new(Int))),
        (
            Int | Ty::Fixed(_),
            "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem",
        ) => (vec![ty.clone()], Ty::Option(Box::new(ty.clone()))),
        (
            Int | Ty::Fixed(_),
            "wrapping_add" | "wrapping_sub" | "wrapping_mul" | "saturating_add" | "saturating_sub"
            | "saturating_mul" | "rem_euclid" | "div_euclid",
        ) => (vec![ty.clone()], ty.clone()),
        // Integer helpers (ADR 0115). `abs` and `pow` on a fixed width trap
        // on overflow (SHK-R001) like the operators; the checked forms do not.
        (Int | Ty::Fixed(_), "wrapping_neg" | "signum") | (Ty::Fixed(_), "abs") => {
            (vec![], ty.clone())
        }
        (Ty::Fixed(_), "pow") => (vec![Int], ty.clone()),
        (Int | Ty::Fixed(_), "checked_neg" | "checked_abs") => {
            (vec![], Ty::Option(Box::new(ty.clone())))
        }
        (Int | Ty::Fixed(_), "checked_pow") => (vec![Int], Ty::Option(Box::new(ty.clone()))),
        (Int | Ty::Fixed(_), "to_string_radix") => (vec![Int], Ty::String),
        (Int, "to_char") => (vec![], Ty::Option(Box::new(Ty::Char))),
        // Width-aware bit methods (shiki_syntax::bit_method).
        (Int | Ty::Fixed(_), "count_ones" | "count_zeros" | "leading_zeros" | "trailing_zeros") => {
            (vec![], Int)
        }
        (Int | Ty::Fixed(_), "rotate_left" | "rotate_right") => (vec![Int], ty.clone()),
        (Int | Ty::Fixed(_), "swap_bytes") => (vec![], ty.clone()),
        (Int | Ty::Fixed(_), "bit") => (vec![Int], Bool),
        (Int | Ty::Fixed(_), "with_bit") => (vec![Int, Bool], ty.clone()),
        (Ty::Option(_), "is_some" | "is_none") | (Ty::Result(..), "is_ok" | "is_err") => {
            (vec![], Bool)
        }
        (Ty::Option(t) | Ty::Result(t, _), "unwrap_or") => (vec![*t.clone()], *t.clone()),
        (Ty::String | Array(_) | Map(..) | Set(_), "is_empty") => (vec![], Bool),
        (Array(t), "push" | "fill") => (vec![*t.clone()], ty.clone()),
        // Updates of an immutable Array (ADR 0115). Each returns the new
        // value; a uniquely owned receiver is updated in place (ADR 0105).
        // An index outside the array traps (SHK-R007), like `xs[i] = x`.
        (Array(t), "insert") => (vec![Int, *t.clone()], ty.clone()),
        (Array(_), "remove_at" | "rotate_left" | "rotate_right") => (vec![Int], ty.clone()),
        (Array(_), "swap") => (vec![Int, Int], ty.clone()),
        (Array(t), "pop") => (
            vec![],
            Ty::Option(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*t.clone(), ty.clone()],
            ))),
        ),
        (Array(_), "split_at") => (
            vec![Int],
            Ty::Named(shiki_syntax::TUPLE.into(), vec![ty.clone(), ty.clone()]),
        ),
        (Array(t), "flatten") if matches!(**t, Array(_)) => (vec![], *t.clone()),
        (Array(_), "slice") => (vec![Int, Int], Ty::Option(Box::new(ty.clone()))),
        // Eager prefix/suffix of a finite Array: the result never has more
        // elements than the receiver. A negative count fails closed (SHK-R007).
        (Array(_), "take" | "skip") => (vec![Int], ty.clone()),
        (Array(t), "sorted") if t.ordered() => (vec![], ty.clone()),
        // One generic entry (ADR 0359): `method_checks` requires Ord.
        (Array(_), "sorted_desc") => (vec![], ty.clone()),
        (Array(t), "is_sorted") if t.ordered() => (vec![], Bool),
        (Array(t), "sort_by_key") | (Iterator(t), "min_by_key" | "max_by_key") => {
            let key = Ty::pure_fn(vec![*t.clone()], Box::new(fresh("K")));
            let output = if name == "sort_by_key" {
                ty.clone()
            } else {
                Ty::Option(t.clone())
            };
            (vec![key], output)
        }
        // Sorting helpers (ADR 0091). The element or key must be an ordered
        // key; the checker enforces it so the snapshot keeps one generic entry.
        (Array(t), "binary_search") => (vec![*t.clone()], Ty::Result(Box::new(Int), Box::new(Int))),
        (Array(t), "binary_search_by_key") => {
            let key = fresh("K");
            (
                vec![key.clone(), Ty::pure_fn(vec![*t.clone()], Box::new(key))],
                Ty::Result(Box::new(Int), Box::new(Int)),
            )
        }
        (Array(t) | Iterator(t), "partition") => {
            let part = Array(t.clone());
            (
                vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))],
                Ty::Named(shiki_syntax::TUPLE.into(), vec![part.clone(), part]),
            )
        }
        (Array(t) | Iterator(t), "group_by_key") => {
            // G only needs `==`; the checker records it as a comparison.
            let key = fresh("G");
            (
                vec![Ty::pure_fn(vec![*t.clone()], Box::new(key.clone()))],
                Array(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![key, Array(t.clone())],
                ))),
            )
        }
        (Array(t) | Iterator(t), "group_by") => {
            // Every group, not only adjacent runs (ADR 0359). The callback
            // runs before the call returns, so its effects are the call's;
            // `method_checks` requires a Map key.
            let key = fresh("G");
            let row = shiki_syntax::EffectRow {
                tail: Some("e".to_owned()),
                ..Default::default()
            };
            return Some(Ty::Function(
                vec![Ty::Function(
                    vec![*t.clone()],
                    Box::new(key.clone()),
                    row.clone(),
                )],
                Box::new(Map(Box::new(key), Box::new(Array(t.clone())))),
                row,
            ));
        }
        (Array(t) | Iterator(t), "top_k" | "bottom_k") => (vec![Int], Array(t.clone())),
        (Array(t) | Iterator(t), "top_k_by_key" | "bottom_k_by_key") => (
            vec![Int, Ty::pure_fn(vec![*t.clone()], Box::new(fresh("K")))],
            Array(t.clone()),
        ),
        (Array(t), "sort_by") => (
            vec![Ty::pure_fn(vec![*t.clone(), *t.clone()], Box::new(Int))],
            ty.clone(),
        ),
        (Array(t), "contains") => (vec![*t.clone()], Bool),
        (Array(_), "is_permutation_of") => (vec![ty.clone()], Bool),
        // Bulk F64 kernels (ADR 0090): a length or grid mismatch traps.
        (Array(t), "add" | "sub" | "mul" | "div") if **t == Ty::F64 => {
            (vec![ty.clone()], ty.clone())
        }
        (Array(t), "scale") if **t == Ty::F64 => (vec![Ty::F64], ty.clone()),
        (Array(t), "add_scaled") if **t == Ty::F64 => (vec![Ty::F64, ty.clone()], ty.clone()),
        (Array(t), "shift") if **t == Ty::F64 => (vec![Int, Ty::F64], ty.clone()),
        (Array(t), "shift2d") if **t == Ty::F64 => (vec![Int, Int, Int, Ty::F64], ty.clone()),
        (Array(t), "roll2d") if **t == Ty::F64 => (vec![Int, Int, Int], ty.clone()),
        (Array(t), "stencil2d") if **t == Ty::F64 => (vec![Int, ty.clone(), Ty::F64], ty.clone()),
        (Array(t), "select") if **t == Bool => {
            let floats = Array(Box::new(Ty::F64));
            (vec![floats.clone(), floats.clone()], floats)
        }
        (Array(t), "index_of") => (vec![*t.clone()], Ty::Option(Box::new(Int))),
        (Array(_), "dedup" | "unique" | "reverse") => (vec![], ty.clone()),
        (Array(_), "windows" | "chunks") => (vec![Int], Array(Box::new(ty.clone()))),
        (Array(_), "concat" | "extend") => (vec![ty.clone()], ty.clone()),
        (Array(_), "reachable") => {
            let indices = Array(Box::new(Int));
            (
                vec![Array(Box::new(indices.clone())), indices],
                Ty::Result(Box::new(ty.clone()), Box::new(Ty::String)),
            )
        }
        (Array(t), "zip") => {
            let u = fresh("U");
            (
                vec![Array(Box::new(u.clone()))],
                Array(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![*t.clone(), u],
                ))),
            )
        }
        (Iterator(t), "sum" | "product") if t.numeric() => (vec![], *t.clone()),
        (Iterator(t), "min" | "max") if t.ordered() => (vec![], Ty::Option(t.clone())),
        (Iterator(t), "nth") => (vec![Int], Ty::Option(t.clone())),
        (Iterator(_), "chain") => (vec![ty.clone()], ty.clone()),
        (Iterator(_), "rev" | "cycle") => (vec![], ty.clone()),
        (Iterator(t), "scan") => {
            let acc = fresh("U");
            (
                vec![
                    acc.clone(),
                    Ty::pure_fn(vec![acc.clone(), *t.clone()], Box::new(acc.clone())),
                ],
                Iterator(Box::new(acc)),
            )
        }
        (Iterator(t), "flatten") => match t.as_ref() {
            Array(u) | Iterator(u) | Ty::Option(u) | Ty::Result(u, _) => {
                (vec![], Iterator(u.clone()))
            }
            _ => return None,
        },
        (Iterator(t), "try_collect") => match t.as_ref() {
            Ty::Result(ok, err) => (vec![], Ty::Result(Box::new(Array(ok.clone())), err.clone())),
            Ty::Option(ok) => (vec![], Ty::Option(Box::new(Array(ok.clone())))),
            _ => return None,
        },
        (Iterator(t), "intersperse") => (vec![*t.clone()], ty.clone()),
        (Iterator(t), "unzip") => {
            let Ty::Named(name, pair) = t.as_ref() else {
                return None;
            };
            if name != shiki_syntax::TUPLE || pair.len() != 2 {
                return None;
            }
            (
                vec![],
                Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![
                        Array(Box::new(pair[0].clone())),
                        Array(Box::new(pair[1].clone())),
                    ],
                ),
            )
        }
        (Iterator(t), "collect_string") if matches!(**t, Ty::Char | Ty::String) => {
            (vec![], Ty::String)
        }
        (Iterator(t), "for_each") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(Ty::Unit))],
            Ty::Unit,
        ),
        (Iterator(t), "min_by" | "max_by") => (
            vec![Ty::pure_fn(vec![*t.clone(), *t.clone()], Box::new(Int))],
            Ty::Option(t.clone()),
        ),
        (Iterator(_), "step_by") => (vec![Int], ty.clone()),
        (Iterator(t), "zip") => {
            let u = fresh("U");
            (
                vec![Iterator(Box::new(u.clone()))],
                Iterator(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![*t.clone(), u],
                ))),
            )
        }
        (Iterator(t), "flat_map") => {
            let output = Iterator(Box::new(fresh("U")));
            (
                vec![Ty::pure_fn(vec![*t.clone()], Box::new(output.clone()))],
                output,
            )
        }
        (Iterator(t), "enumerate") => (
            vec![],
            Iterator(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![Int, *t.clone()],
            ))),
        ),
        (Array(t), "first" | "last") => (vec![], Ty::Option(t.clone())),
        (Array(_) | Map(..) | Set(_) | Ty::EnumSet(_) | Ty::EnumMap(..), "len") => (vec![], Int),
        (Ty::EnumSet(_) | Ty::EnumMap(..), "is_empty") => (vec![], Bool),
        (Ty::EnumSet(e), "insert" | "remove") => (vec![*e.clone()], ty.clone()),
        (Ty::EnumSet(e), "contains") => (vec![*e.clone()], Bool),
        (Ty::EnumSet(_), "union" | "intersection" | "difference" | "symmetric_difference") => {
            (vec![ty.clone()], ty.clone())
        }
        (Ty::EnumSet(_), "is_subset" | "is_superset") => (vec![ty.clone()], Bool),
        (Ty::EnumSet(e), "iter") => (vec![], Iterator(e.clone())),
        (Ty::EnumSet(e), "to_array") => (vec![], Array(e.clone())),
        (Ty::EnumMap(e, v), "get") => (vec![*e.clone()], *v.clone()),
        (Ty::EnumMap(e, v), "set" | "with") => (vec![*e.clone(), *v.clone()], ty.clone()),
        (Ty::EnumMap(e, _), "keys") => (vec![], Iterator(e.clone())),
        (Ty::EnumMap(_, v), "values") => (vec![], Iterator(v.clone())),
        (Ty::EnumMap(e, v), "entries" | "iter") => (
            vec![],
            Iterator(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*e.clone(), *v.clone()],
            ))),
        ),
        (Ty::Deque(_) | Ty::BinaryHeap(_), "is_empty") => (vec![], Bool),
        (Ty::Deque(_) | Ty::BinaryHeap(_), "len") => (vec![], Int),
        (Ty::Deque(t), "push_back" | "push_front") | (Ty::BinaryHeap(t), "push") => {
            (vec![*t.clone()], ty.clone())
        }
        (Ty::Deque(t), "front" | "back") | (Ty::BinaryHeap(t), "peek") => {
            (vec![], Ty::Option(t.clone()))
        }
        (Ty::Deque(t), "get") => (vec![Int], Ty::Option(t.clone())),
        (Ty::Deque(t), "pop_front" | "pop_back") | (Ty::BinaryHeap(t), "pop") => (
            vec![],
            Ty::Option(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*t.clone(), ty.clone()],
            ))),
        ),
        (Ty::Deque(t) | Ty::BinaryHeap(t), "iter") => (vec![], Iterator(t.clone())),
        // Struct of arrays (ADR 0109): rows in, rows out. Columns are read
        // and written as fields (`xs.x`), not through methods.
        (Ty::Soa(_), "len") => (vec![], Int),
        (Ty::Soa(_), "is_empty") => (vec![], Bool),
        (Ty::Soa(t), "get") => (vec![Int], Ty::Option(t.clone())),
        (Ty::Soa(t), "push") => (vec![*t.clone()], ty.clone()),
        (Ty::Soa(t), "pop") => (
            vec![],
            Ty::Option(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*t.clone(), ty.clone()],
            ))),
        ),
        (Ty::Soa(t), "iter") => (vec![], Iterator(t.clone())),
        (Ty::Soa(t), "to_array") => (vec![], Array(t.clone())),
        (Iterator(t), "to_deque") => (vec![], Ty::Deque(t.clone())),
        (Iterator(t), "to_min_heap" | "to_max_heap") => (vec![], Ty::BinaryHeap(t.clone())),
        (Iterator(t), "to_min_heap_by_key" | "to_max_heap_by_key") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(fresh("K")))],
            Ty::BinaryHeap(t.clone()),
        ),
        (Iterator(t), "to_sorted_set") => (vec![], Set(t.clone())),
        // `to_map` takes every Map key, `to_sorted_map` only built-in ones.
        (Iterator(t), "to_map" | "to_sorted_map") => {
            let Ty::Named(name, pair) = t.as_ref() else {
                return None;
            };
            if name != shiki_syntax::TUPLE || pair.len() != 2 {
                return None;
            }
            (
                vec![],
                Map(Box::new(pair[0].clone()), Box::new(pair[1].clone())),
            )
        }
        (Set(k), "min" | "max") | (Map(k, _), "min_key" | "max_key") => {
            (vec![], Ty::Option(k.clone()))
        }
        (Map(k, v), "min" | "max") => (
            vec![],
            Ty::Option(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*k.clone(), *v.clone()],
            ))),
        ),
        (Map(k, v), "range" | "range_inclusive") => (
            vec![*k.clone(), *k.clone()],
            Iterator(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*k.clone(), *v.clone()],
            ))),
        ),
        (Set(k), "range" | "range_inclusive") => {
            (vec![*k.clone(), *k.clone()], Iterator(k.clone()))
        }
        (Map(k, v), "insert") => (vec![*k.clone(), *v.clone()], ty.clone()),
        // Set algebra and Map helpers (ADR 0115), mirroring EnumSet.
        (Set(_), "union" | "intersection" | "difference" | "symmetric_difference")
        | (Map(..), "merge") => (vec![ty.clone()], ty.clone()),
        (Set(_), "is_subset" | "is_superset" | "is_disjoint") => (vec![ty.clone()], Bool),
        (Set(k), "to_array") => (vec![], Array(k.clone())),
        (Map(k, v), "get_or") => (vec![*k.clone(), *v.clone()], *v.clone()),
        // Stage 2 writes `m[k] op= v` and `m.update_or(k, v, f)` with these
        // for the host (ADR 0355), and rejects them in a program as written.
        (Map(k, _), "__key") => (vec![*k.clone()], *k.clone()),
        (Map(_, v), "__value") => (vec![*v.clone()], *v.clone()),
        (Map(k, v), "__entry") => (vec![*k.clone()], *v.clone()),
        (Map(k, v), "__seed") => (vec![*k.clone(), *v.clone()], ty.clone()),
        (Map(k, v), "update") => (
            vec![*k.clone(), Ty::pure_fn(vec![*v.clone()], v.clone())],
            ty.clone(),
        ),
        (Map(k, v), "upsert") => (
            vec![
                *k.clone(),
                *v.clone(),
                Ty::pure_fn(vec![*v.clone()], v.clone()),
            ],
            ty.clone(),
        ),
        (Map(k, v), "filter") => (
            vec![Ty::pure_fn(vec![*k.clone(), *v.clone()], Box::new(Bool))],
            ty.clone(),
        ),
        (Map(k, v), "map_values") => {
            let u = Box::new(fresh("U"));
            (
                vec![Ty::pure_fn(vec![*v.clone()], u.clone())],
                Map(k.clone(), u),
            )
        }
        (Map(k, _), "remove") | (Set(k), "remove" | "insert") => (vec![*k.clone()], ty.clone()),
        (Map(k, _), "contains_key") | (Set(k), "contains") => (vec![*k.clone()], Bool),
        (Map(k, v), "get") => (vec![*k.clone()], Ty::Option(v.clone())),
        (Map(k, _), "keys") | (Set(k), "iter") => (vec![], Iterator(k.clone())),
        (Map(k, v), "entries" | "iter") => (
            vec![],
            Iterator(Box::new(Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![*k.clone(), *v.clone()],
            ))),
        ),
        (Map(_, v), "values") => (vec![], Iterator(v.clone())),
        (Array(t), "get") => (vec![Int], Ty::Option(t.clone())),
        (Array(t), "iter") => (vec![], Iterator(t.clone())),
        (Iterator(t), "collect") => (vec![], Array(t.clone())),
        (Iterator(t), "map") => {
            let u = Box::new(fresh("U"));
            (vec![Ty::pure_fn(vec![*t.clone()], u.clone())], Iterator(u))
        }
        (Iterator(t), "filter_map" | "find_map") => {
            let u = Box::new(fresh("U"));
            let callback = Ty::pure_fn(vec![*t.clone()], Box::new(Ty::Option(u.clone())));
            (
                vec![callback],
                if name == "find_map" {
                    Ty::Option(u)
                } else {
                    Iterator(u)
                },
            )
        }
        (Iterator(t), "all" | "any" | "find" | "position" | "rfind" | "rposition") => {
            let result = match name {
                "find" | "rfind" => Ty::Option(t.clone()),
                "position" | "rposition" => Ty::Option(Box::new(Int)),
                _ => Bool,
            };
            (vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))], result)
        }
        (Iterator(t), "next") => (
            vec![],
            Ty::Named(
                shiki_syntax::TUPLE.into(),
                vec![Ty::Option(t.clone()), ty.clone()],
            ),
        ),
        (Iterator(t), "first" | "last") => (vec![], Ty::Option(t.clone())),
        (Iterator(_), "count") => (vec![], Int),
        (Iterator(t), "reduce") => (
            vec![Ty::pure_fn(vec![*t.clone(), *t.clone()], t.clone())],
            Ty::Option(t.clone()),
        ),
        (Iterator(t), "try_for_each") => {
            let result = Ty::Result(Box::new(Ty::Unit), Box::new(fresh("E")));
            (
                vec![Ty::pure_fn(vec![*t.clone()], Box::new(result.clone()))],
                result,
            )
        }
        (Iterator(t), "try_fold") => {
            let acc = fresh("U");
            let result = Ty::Result(Box::new(acc.clone()), Box::new(fresh("E")));
            (
                vec![
                    acc.clone(),
                    Ty::pure_fn(vec![acc, *t.clone()], Box::new(result.clone())),
                ],
                result,
            )
        }
        (Iterator(t), "filter" | "skip_while" | "take_while") => (
            vec![Ty::pure_fn(vec![*t.clone()], Box::new(Bool))],
            ty.clone(),
        ),
        (Iterator(_), "take" | "skip") => (vec![Int], ty.clone()),
        (Iterator(t), "fold") => {
            let acc = fresh("U");
            (
                vec![
                    acc.clone(),
                    Ty::pure_fn(vec![acc.clone(), *t.clone()], Box::new(acc.clone())),
                ],
                acc,
            )
        }
        _ => view_signature(ty, name)?,
    };
    Some(Ty::pure_fn(params, Box::new(result)))
}

/// Members of the built-in type and effect namespaces, for completion and
/// for close-name suggestions on an unknown `Namespace.member`.
pub fn namespace_members(receiver: &str) -> &'static [&'static str] {
    // A namespace written in Shiki (ADR 0291) lists its module's public
    // functions; `IMPLICIT_MODULES` is the one list of them.
    if let Some(&(_, _, members)) = shiki_syntax::IMPLICIT_MODULES
        .iter()
        .find(|(alias, _, _)| *alias == receiver)
    {
        return members;
    }
    match receiver {
        "F64" => &[
            "PI",
            "E",
            "MAX",
            "MIN",
            "MIN_POSITIVE",
            "EPSILON",
            "INFINITY",
            "NEG_INFINITY",
            "NAN",
            "from_bits",
        ],
        "F32" => &FLOAT_LIMITS,
        "Int" => &["MIN", "MAX", "parse_radix"],
        "Array" => &["filled", "from_fn"],
        "Ai" => &[
            "multi_head",
            "chat",
            "generate",
            "generate_int",
            "logits",
            "logits_i8",
            "quantize_i8",
            "embed",
            "embed_batch",
            "rerank",
            "stream",
            "next",
            "cancel",
            "tool",
        ],
        "Task" => &["all", "join", "select", "sleep", "timeout", "zip"],
        "Channel" => &["new", "send", "recv", "select", "close"],
        "Atomic" => &["new", "load", "store", "compare_exchange", "fetch_add"],
        "Cell" => &["new"],
        "Mutex" | "Semaphore" => &["new", "with"],
        "Dns" => &["resolve"],
        "Smtp" => &["send"],
        "Sys" => &["platform", "hostname", "pid", "cwd", "home_dir", "temp_dir"],
        "Signal" => &["listen", "next"],
        "Https" => &["get", "listen", "connect", "request"],
        "Http2" => &["connect"],
        "Http3" => &["request"],
        "Http" => &[
            "handle",
            "handle_request",
            "get",
            "serve_once",
            "connect",
            "disconnect",
            "send",
            "protocol",
            "listen",
            "accept",
            "respond",
            "close",
            "shutdown",
            "drain",
            "request",
            "while_open",
            "worker_limit",
        ],
        "Serial" => &["open", "open_with", "read", "write", "close"],
        "Io" => &[
            "read",
            "read_until",
            "read_line",
            "write",
            "flush",
            "close",
            "stdin",
            "stdout",
            "stderr",
            "buffer",
            "contents",
        ],
        "Udp" => &["bind", "send_to", "recv_from", "local_address", "close"],
        "Tcp" => &[
            "exchange",
            "connect",
            "connect_tls",
            "listen",
            "accept",
            "local_address",
            "read",
            "read_exact",
            "write",
            "send",
            "send_text",
            "send_binary",
            "recv",
            "recv_text",
            "recv_binary",
            "chunks",
            "next",
            "close",
        ],
        "WebSocket" => &[
            "exchange",
            "connect",
            "connect_tls",
            "accept",
            "accept_tls",
            "send",
            "messages",
            "next",
            "send_text",
            "send_binary",
            "recv",
            "recv_text",
            "recv_binary",
            "close",
        ],
        "WebRtc" => &["loopback", "loopback_bytes"],
        "Rpc" => &["call", "call_int", "call_json"],
        "EventStore" => &[
            "append",
            "read",
            "subscribe",
            "load",
            "save",
            "put",
            "get",
            "keys",
            "remove",
        ],
        "Db" => &[
            "query",
            "execute",
            "begin",
            "query_in",
            "execute_in",
            "commit",
            "rollback",
            "handle",
        ],
        "Sql" => &[
            "query",
            "query_int",
            "transaction",
            "query_params",
            "transaction_params",
        ],
        "Process" => &["run", "spawn"],
        "Console" => &["capture", "handle"],
        "Clock" => &["handle", "now_millis", "monotonic_nanos"],
        "Csv" => &[
            "encode",
            "decode",
            "encode_with",
            "decode_with",
            "encode_sorted",
            "encode_options",
            "decode_options",
            "decode_record",
            "records",
            "record_at",
            "columns",
        ],
        "Json" => &[
            "encode",
            "decode",
            "encode_declared",
            "encode_pretty",
            "decode_lenient",
        ],
        "Toml" | "Yaml" => &["encode", "decode"],
        "Cli" => &[
            "args",
            "stdin",
            "stderr",
            "parse",
            "read_line",
            "is_terminal",
            "color",
            "progress",
            "exit",
        ],
        "Env" => &["get", "list"],
        "Random" => &[
            "handle",
            "bytes",
            "uniform",
            "integers",
            "normal",
            "bernoulli",
            "sample_indices",
            "next_u64",
            "next_f64",
            "next_int",
            "next_range",
            "next_bernoulli",
            "next_normal",
            "next_exponential",
            "next_poisson",
            "next_weighted",
            "fill_uniform",
            "fill_integers",
            "fill_normal",
            "fill_bernoulli",
            "fill_exponential",
            "fill_poisson",
            "fill_weighted",
            "fill_sample_indices",
        ],
        "Crypto" => &[
            "hmac_sha256",
            "hmac_sha256_verify",
            "hmac_sha512",
            "hmac_sha512_verify",
            "hkdf_sha256",
            "aes256gcm_seal",
            "aes256gcm_open",
            "ed25519_public",
            "ed25519_sign",
            "rs256_sign",
            "rs256_verify",
            "es256_sign",
            "es256_verify",
            "ed25519_verify",
            "password_hash",
            "password_verify",
        ],
        "Uuid" => &["parse", "bytes", "from_bytes", "v4", "v7"],
        "Digest" => &[
            "hash",
            "init",
            "update",
            "finish",
            "algorithm",
            "length",
            "hmac",
            "hmac_verify",
            "siphash24",
            "blake3_keyed",
            "blake3_derive_key",
            "blake3_xof",
        ],
        "Regex" => &[
            "is_match",
            "find",
            "find_all",
            "replace_all",
            "capture",
            "capture_named",
            "split",
            "captures",
            "captures_all",
            "find_span",
            "find_all_spans",
            "replace",
            "escape",
            "replace_expand",
            "replace_all_expand",
            "segments",
        ],
        "Bytes" => &[
            "utf8",
            "from_utf8",
            "from_latin1",
            "from_windows1252",
            "from_shift_jis",
            "hex",
            "from_hex",
            "base64",
            "from_base64",
            "base64url",
            "from_base64url",
            "to_latin1",
            "to_windows1252",
            "to_shift_jis",
            "f32_from_be",
            "f32_from_le",
            "f32_to_be",
            "f32_to_le",
            "f64_from_be",
            "f64_from_le",
            "f64_to_be",
            "f64_to_le",
        ],
        "Hash" => &["sha256", "sha512", "sha256_bytes", "sha512_bytes", "crc32"],
        "Fs" => &[
            "handle_read",
            "handle_read_bytes",
            "read_text",
            "lines",
            "next",
            "close",
            "csv",
            "next_record",
            "close_records",
            "write_text",
            "read_bytes",
            "write_bytes",
            "list",
            "create_dir",
            "exists",
            "metadata",
            "append_text",
            "rename",
            "remove",
            "replace_text",
            "replace_bytes",
            "open_reader",
            "create_writer",
            "append_writer",
            "read_at",
            "seek",
            "position",
            "write_at",
            "create_temp_dir",
            "create_temp_file",
            "remove_temp",
        ],
        "C" => &["abs"],
        "Wit" => &["apply", "call", "call_unit"],
        "Gc" => &[
            "heap", "alloc", "get", "id", "link", "unlink", "child", "weak", "upgrade", "collect",
            "stats",
        ],
        "Char" => &["from_int"],
        "Map" | "Set" | "SortedMap" | "SortedSet" => &["new", "from"],
        "Deque" => &["new"],
        "Complex" => COMPLEX_STATICS,
        "EnumSet" => &["empty", "all", "single", "from_array"],
        "EnumMap" => &["from_fn", "filled"],
        "BinaryHeap" => &["new", "min", "max", "min_by_key", "max_by_key"],
        "Soa" => &["new", "with_capacity", "from_array", "from_columns"],
        _ => &[],
    }
}
