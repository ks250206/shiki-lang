//! Generated Rust has no normalization tables (ADR 0385). `lower_library`
//! rejects a library that needs them, before it generates this module.
use crate::value::Value as V;
use shiki_syntax::{Diagnostic, Fallible, Span};

pub fn call(_: &str, _: &[V], span: Span) -> Fallible<V> {
    Err(Diagnostic::new(
        "SHK-B001",
        span,
        "Unicode normalization is not available in library exports",
    ))
}
