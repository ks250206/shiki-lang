//! Standard modules added after the Stage 0 seed was frozen (ADR 0310).
//! Keep the registry independent of the interpreter so the syntax crate's
//! reference generator can use it without a dependency cycle.
use std::io;

macro_rules! plot_module {
    ($suffix:literal) => {
        (
            concat!("std.plot.export.", $suffix),
            include_str!(concat!(
                "../../shiki-syntax/std/plot/export/",
                $suffix,
                ".shiki"
            )),
        )
    };
}

pub const EXTRA_STANDARD_MODULES: &[(&str, &str)] = &[
    (
        "std.special",
        include_str!("../../shiki-syntax/std/special.shiki"),
    ),
    ("std.fft", include_str!("../../shiki-syntax/std/fft.shiki")),
    ("std.ffi", include_str!("../../shiki-syntax/std/ffi.shiki")),
    (
        "std.integrate",
        include_str!("../../shiki-syntax/std/integrate.shiki"),
    ),
    (
        "std.autodiff",
        include_str!("../../shiki-syntax/std/autodiff.shiki"),
    ),
    (
        "std.plot.export",
        include_str!("../../shiki-syntax/std/plot/export.shiki"),
    ),
    plot_module!("bitmap"),
    plot_module!("flate"),
    plot_module!("vector"),
    plot_module!("fonts"),
    plot_module!("truetype"),
    plot_module!("regular"),
    plot_module!("bold"),
    plot_module!("svg"),
];

pub fn all_standard_modules() -> impl Iterator<Item = (&'static str, &'static str)> {
    shiki_syntax::STANDARD_MODULES
        .iter()
        .chain(EXTRA_STANDARD_MODULES)
        .copied()
}

pub fn standard_module(path: &str) -> Option<&'static str> {
    all_standard_modules().find_map(|(name, source)| (name == path).then_some(source))
}

/// Preserve local overrides and propagate all errors except missing files.
pub fn with_standard_module(path: &str, source: io::Result<String>) -> io::Result<String> {
    match source {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            standard_module(path).map(str::to_owned).ok_or(e)
        }
        result => result,
    }
}
