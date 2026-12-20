//! Standard modules added after the Stage 0 syntax freeze (ADR 0346).
use std::io;

type Module = (&'static str, &'static str);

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

pub const EXTRA_STANDARD_MODULES: &[Module] = &[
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

pub fn all_standard_modules() -> impl Iterator<Item = &'static Module> {
    shiki_syntax::STANDARD_MODULES
        .iter()
        .chain(EXTRA_STANDARD_MODULES)
}

pub fn standard_module(path: &str) -> Option<&'static str> {
    all_standard_modules()
        .find(|(name, _)| *name == path)
        .map(|(_, source)| *source)
}

pub fn with_standard_module(path: &str, source: io::Result<String>) -> io::Result<String> {
    source.or_else(|error| {
        if error.kind() == io::ErrorKind::NotFound
            && let Some(text) = standard_module(path)
        {
            return Ok(text.to_owned());
        }
        Err(error)
    })
}
