//! The `shiki.sites` section of a WasmGC module (ADR 0279), as the trap
//! report of the Node host returns it. The CLI and the packaged Stage 2
//! host share these rules.
use shiki_syntax::Span;

/// A trap site or call frame: the function, its file, start and end, and for
/// a site the code and message. A site without a file has no position. A
/// synthetic span would not say so: it can be the address of generated code
/// that belongs to some other source text.
pub type Site = (String, Option<usize>, usize, usize, String, String);

pub fn position(site: &Site) -> Option<Span> {
    let (_, file, start, end, ..) = *site;
    file.map(|file| Span { file, start, end })
}

/// The innermost position. A failure inside library code without a source
/// belongs to the call that entered it, as in the interpreter.
pub fn nearest(sites: &[Site], known: impl Fn(Span) -> bool) -> Option<Span> {
    sites.iter().filter_map(position).find(|&s| known(s))
}
