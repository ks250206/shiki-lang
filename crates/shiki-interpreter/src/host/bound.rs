//! A policy limit. The native host provider compiles this file too.
use serde::Deserialize;

// Validate both Policy::load and direct serde deserialization, before
// converting to a duration or allocating a buffer.
#[derive(Deserialize)]
#[serde(try_from = "usize")]
pub(in crate::host) struct Bound<const DEFAULT: usize, const MAX: usize>(pub(in crate::host) usize);

impl<const D: usize, const M: usize> Default for Bound<D, M> {
    fn default() -> Self {
        Self(D)
    }
}
impl<const D: usize, const M: usize> TryFrom<usize> for Bound<D, M> {
    type Error = String;
    fn try_from(n: usize) -> std::result::Result<Self, String> {
        if (1..=M).contains(&n) {
            Ok(Self(n))
        } else {
            Err(format!("expected a limit in 1..={M}"))
        }
    }
}
