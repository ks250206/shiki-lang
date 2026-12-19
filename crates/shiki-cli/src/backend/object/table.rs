use crate::Lines;
use serde_json::json;
use shiki_interpreter::{
    ABI_VERSION,
    native_codegen::{Error, Frame},
};
use shiki_syntax::Span;
// Native-endian words and byte offsets, no pointer relocations. Store the
// display and JSON forms so the runtime needs neither source files nor a
// Unicode/JSON library. Keep this layout in sync with startup.c.
pub fn table(
    sources: &[(String, String)],
    frames: &[Frame],
    sites: &[Span],
) -> Result<Vec<u8>, Error> {
    let size_error = || Error::Plan("native source table exceeds 4 GiB");
    let word = |n: usize| u32::try_from(n).map_err(|_| size_error());
    let mut words = vec![
        ABI_VERSION,
        shiki_interpreter::native_codegen::SLOT_VERSION,
        word(frames.len())?,
        word(sites.len())?,
    ];
    let base = word((4 + 11 * (frames.len() + sites.len())) * 4)?;
    let mut strings = Vec::new();
    let mut string = |s: &str| {
        let offset = word(strings.len())?
            .checked_add(base)
            .ok_or_else(size_error)?;
        strings.extend_from_slice(s.as_bytes());
        strings.push(0);
        Ok::<_, Error>(offset)
    };
    let lines = sources
        .iter()
        .map(|(_, s)| Lines::new(s))
        .collect::<Vec<_>>();
    let generated = Lines::new("");
    for (name, span) in frames
        .iter()
        .map(|f| (f.name.as_str(), f.span))
        .chain(sites.iter().map(|&s| ("", s)))
    {
        let path = sources
            .get(span.file)
            .map_or("<generated>", |s| s.0.as_str());
        let line = lines.get(span.file).unwrap_or(&generated);
        let (l, c) = line.line_column(span.start);
        let (el, ec) = line.line_column(span.end);
        words.extend([
            word(span.file)?,
            word(span.start)?,
            word(span.end)?,
            word(l)?,
            word(c)?,
            word(el)?,
            word(ec)?,
            string(path)?,
            string(&json!(path).to_string())?,
            string(name)?,
            string(&json!(name).to_string())?,
        ]);
    }
    let mut bytes = words
        .into_iter()
        .flat_map(u32::to_ne_bytes)
        .collect::<Vec<_>>();
    bytes.extend(strings);
    word(bytes.len())?;
    Ok(bytes)
}
