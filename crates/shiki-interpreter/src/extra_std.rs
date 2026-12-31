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
    ("std.js", include_str!("../../shiki-syntax/std/js.shiki")),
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

/// Wrappers that call operations the frozen checker does not know (ADRs 0326,
/// 0381 and 0382). A loader that installs `sync_api::Prelude` appends them to the
/// bundled module of that name. The module also has to load without them.
pub fn standard_extension(path: &str) -> Option<&'static str> {
    Some(match path {
        "std.archive" => include_str!("std_extensions/archive.shiki.in"),
        "std.compress" => include_str!("std_extensions/compress.shiki.in"),
        "std.fs" => include_str!("std_extensions/fs.shiki.in"),
        "std.io" => include_str!("std_extensions/io.shiki.in"),
        "std.tiff" => include_str!("std_extensions/tiff.shiki.in"),
        "std.net" => include_str!("../../shiki-cli/src/net_extensions.shiki.in"),
        "std.sync" => include_str!("../../shiki-cli/src/sync_extensions.shiki.in"),
        _ => return None,
    })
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
