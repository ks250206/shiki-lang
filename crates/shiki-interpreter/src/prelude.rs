//! Portable receiver methods. Type checking and compatibility snapshots use
//! the same signature resolver. Inference creates a fresh U for each map/fold.
use crate::Ty;
use Ty::{Array, Bool, Function, Int, Iterator, Map, Set};

pub const METHODS: &[&str] = &[
    "byte_len",
    "checked_add",
    "checked_div",
    "checked_mul",
    "checked_rem",
    "checked_sub",
    "collect",
    "contains",
    "contains_key",
    "ends_with",
    "enumerate",
    "filter",
    "first",
    "fold",
    "get",
    "insert",
    "is_empty",
    "is_err",
    "is_none",
    "is_ok",
    "is_some",
    "iter",
    "keys",
    "last",
    "len",
    "map",
    "push",
    "remove",
    "slice",
    "sorted",
    "split",
    "starts_with",
    "take",
    "to_int",
    "trim",
    "unwrap_or",
    "values",
    "zip",
];

pub fn signatures() -> std::collections::BTreeMap<String, String> {
    let param = |s: &str| Box::new(Ty::Param(s.into()));
    let mut api = std::collections::BTreeMap::new();
    for ty in [
        Int,
        Ty::String,
        Ty::Option(param("T")),
        Ty::Result(param("T"), param("E")),
        Array(param("T")),
        Map(param("K"), param("V")),
        Set(param("K")),
        Iterator(param("T")),
    ] {
        for name in METHODS {
            if let Some(method) = signature(&ty, name, || Ty::Param("U".into())) {
                api.insert(format!("{ty}.{name}"), method.to_string());
            }
        }
    }
    for element in [Int, Ty::F64, Ty::Char, Ty::Bool, Ty::String] {
        let array = Array(Box::new(element));
        api.insert(
            format!("{array}.sorted"),
            signature(&array, "sorted", || unreachable!())
                .unwrap()
                .to_string(),
        );
    }
    api
}

pub(crate) fn signature(ty: &Ty, name: &str, fresh: impl FnOnce() -> Ty) -> Option<Ty> {
    let (params, result) = match (ty, name) {
        (Ty::String, "len" | "byte_len") => (vec![], Int),
        (Ty::String, "get") => (vec![Int], Ty::Option(Box::new(Ty::Char))),
        (Ty::String, "starts_with" | "ends_with" | "contains") => (vec![Ty::String], Bool),
        (Ty::String, "trim") => (vec![], Ty::String),
        (Ty::String, "split") => (vec![Ty::String], Array(Box::new(Ty::String))),
        (Ty::String, "to_int") => (vec![], Ty::Option(Box::new(Int))),
        (Int, "checked_add" | "checked_sub" | "checked_mul" | "checked_div" | "checked_rem") => {
            (vec![Int], Ty::Option(Box::new(Int)))
        }
        (Ty::Option(_), "is_some" | "is_none") | (Ty::Result(..), "is_ok" | "is_err") => {
            (vec![], Bool)
        }
        (Ty::Option(t) | Ty::Result(t, _), "unwrap_or") => (vec![*t.clone()], *t.clone()),
        (Ty::String | Array(_) | Map(..) | Set(_), "is_empty") => (vec![], Bool),
        (Array(t), "push") => (vec![*t.clone()], ty.clone()),
        (Array(_), "slice") => (vec![Int, Int], Ty::Option(Box::new(ty.clone()))),
        (Array(t), "sorted") if matches!(**t, Int | Ty::F64 | Ty::Char | Bool | Ty::String) => {
            (vec![], ty.clone())
        }
        (Array(t), "zip") => {
            let u = fresh();
            (
                vec![Array(Box::new(u.clone()))],
                Array(Box::new(Ty::Named(
                    shiki_syntax::TUPLE.into(),
                    vec![*t.clone(), u],
                ))),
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
        (Array(_) | Map(..) | Set(_), "len") => (vec![], Int),
        (Map(k, v), "insert") => (vec![*k.clone(), *v.clone()], ty.clone()),
        (Map(k, _), "remove") | (Set(k), "remove" | "insert") => (vec![*k.clone()], ty.clone()),
        (Map(k, _), "contains_key") | (Set(k), "contains") => (vec![*k.clone()], Bool),
        (Map(k, v), "get") => (vec![*k.clone()], Ty::Option(v.clone())),
        (Map(k, _), "keys") | (Set(k), "iter") => (vec![], Iterator(k.clone())),
        (Map(_, v), "values") => (vec![], Iterator(v.clone())),
        (Array(t), "get") => (vec![Int], Ty::Option(t.clone())),
        (Array(t), "iter") => (vec![], Iterator(t.clone())),
        (Iterator(t), "collect") => (vec![], Array(t.clone())),
        (Iterator(t), "map") => {
            let u = Box::new(fresh());
            (vec![Function(vec![*t.clone()], u.clone())], Iterator(u))
        }
        (Iterator(t), "filter") => (vec![Function(vec![*t.clone()], Box::new(Bool))], ty.clone()),
        (Iterator(_), "take") => (vec![Int], ty.clone()),
        (Iterator(t), "fold") => {
            let acc = fresh();
            (
                vec![
                    acc.clone(),
                    Function(vec![acc.clone(), *t.clone()], Box::new(acc.clone())),
                ],
                acc,
            )
        }
        _ => return None,
    };
    Some(Function(params, Box::new(result)))
}
