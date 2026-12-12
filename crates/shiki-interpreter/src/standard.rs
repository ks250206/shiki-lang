//! Signatures stay in the checker. The evaluator and AOT targets share
//! the same pure implementations and value/error conversions.
mod calendar;
mod common;
mod formats;
pub(crate) mod raster;
use crate::{types::Ty, value::Value as V};
use common::*;
pub use formats::convert;
use shiki_syntax::{Fallible, Span, TUPLE};

pub fn is_format(name: &str) -> bool {
    matches!(
        name,
        "Toml.encode" | "Toml.decode" | "Yaml.encode" | "Yaml.decode"
    )
}

pub fn signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Int, String as Str};
    Some(match name {
        "Calendar.date" => (vec![Str], Str),
        "Calendar.parse" => (vec![Str], Int),
        "Calendar.format" => (vec![Int, Str], Str),
        "Calendar.resolve" => (vec![Str, Str], Ty::Array(Box::new(Int))),
        _ => return raster_signature(name),
    })
}

fn raster_signature(name: &str) -> Option<(Vec<Ty>, Ty)> {
    use Ty::{Array, F64, Int, Named};
    let bytes = || Array(Box::new(Int));
    let image = || Named(TUPLE.into(), vec![Int, Int, bytes()]);
    let mut params = vec![Int, Int, bytes()];
    match name {
        "Raster.decode" => return Some((vec![bytes()], image())),
        "Raster.png" | "Raster.jpeg" => return Some((params, bytes())),
        "Raster.crop" => params.extend([Int, Int, Int, Int]),
        "Raster.resize" => params.extend([Int, Int]),
        "Raster.convolve" => params.push(Array(Box::new(F64))),
        "Raster.gray" | "Raster.rgb" => (),
        _ => return None,
    }
    Some((params, image()))
}

pub fn call(name: &str, args: &[V], span: Span) -> Option<Fallible<V>> {
    if name.starts_with("Raster.") {
        return Some(result(raster::run(name, args), span));
    }
    if name.starts_with("Calendar.") {
        return Some(result(calendar::run(name, args, span), span));
    }
    None
}
