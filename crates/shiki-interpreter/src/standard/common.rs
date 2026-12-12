use crate::value::Value as V;
use shiki_syntax::{Fallible, Literal as L, Span};

pub(super) type Data<T> = Result<T, String>;

pub(super) fn text(v: &V) -> &str {
    let V::Lit(L::String(s)) = v else {
        unreachable!()
    };
    s
}
pub(super) fn string(s: String) -> V {
    V::Lit(L::String(s))
}
pub(super) fn int(n: i64) -> V {
    V::Lit(L::Int(n))
}

pub(super) fn result(value: Data<V>, span: Span) -> Fallible<V> {
    match value {
        Ok(v) => V::variant("Ok", vec![v], span),
        Err(e) => V::variant("Err", vec![string(e)], span),
    }
}
