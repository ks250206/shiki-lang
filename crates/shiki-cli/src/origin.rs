//! Where each byte of a rewritten module was written. Every pass that adapts
//! a module for the seed records what it copied, replaced and inserted, so a
//! diagnostic never has to search the source for a similar text.
use shiki_syntax::Span;
use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// The same bytes as the origin.
    Copied,
    /// Stands for the whole origin, as a renamed variable does.
    Replaced,
    /// Nobody wrote it. The origin is only the nearest place.
    Inserted,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    at: usize,
    len: usize,
    from: usize,
    size: usize,
    kind: Kind,
}

/// Consecutive pieces that cover the generated text.
#[derive(Clone, Debug, Default)]
pub struct Origin(Vec<Piece>);

// Text that a pass assembles as a string carries marks around the parts it
// took from the source: BEGIN from ':' size END-OF-HEAD text CLOSE. Unicode
// reserves these characters for such internal use.
const BEGIN: char = '\u{fdd0}';
const HEAD: char = '\u{fdd1}';
const CLOSE: char = '\u{fdd2}';

/// Whether marks can be told apart from the text of `source`.
pub fn markable(source: &str) -> bool {
    !source.contains([BEGIN, HEAD, CLOSE])
}

/// `text` as a stand-in for `range` of the source.
pub fn renamed(range: Range<usize>, text: &str) -> String {
    format!(
        "{BEGIN}{}:{}:r{HEAD}{text}{CLOSE}",
        range.start,
        range.len()
    )
}

/// A copy of `range` of the source.
pub fn copied(source: &str, range: Range<usize>) -> String {
    let text = &source[range.clone()];
    format!(
        "{BEGIN}{}:{}:c{HEAD}{text}{CLOSE}",
        range.start,
        range.len()
    )
}

/// Builds a rewritten text beside its origin.
pub struct Rewrite<'a> {
    source: &'a str,
    out: String,
    pieces: Vec<Piece>,
    marks: bool,
}

impl<'a> Rewrite<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            out: String::new(),
            pieces: Vec::new(),
            marks: markable(source),
        }
    }

    fn push(&mut self, text: &str, from: Range<usize>, kind: Kind) {
        if text.is_empty() {
            return;
        }
        self.pieces.push(Piece {
            at: self.out.len(),
            len: text.len(),
            from: from.start,
            size: from.len(),
            kind,
        });
        self.out.push_str(text);
    }

    pub fn copy(&mut self, range: Range<usize>) {
        let source = self.source;
        self.push(&source[range.clone()], range, Kind::Copied);
    }

    pub fn insert(&mut self, text: &str) {
        let at = self.pieces.last().map_or(0, |p| p.from + p.size);
        self.push(text, at..at, Kind::Inserted);
    }

    pub fn append(&mut self, other: Self) {
        let base = self.out.len();
        self.out.push_str(&other.out);
        self.pieces.extend(other.pieces.into_iter().map(|p| Piece {
            at: base + p.at,
            ..p
        }));
    }

    /// Replace `range` of the source. Marks in `text` name its copied parts.
    pub fn replace(&mut self, range: Range<usize>, text: &str) {
        if !self.marks || !text.contains(BEGIN) {
            let kind = if range.is_empty() {
                Kind::Inserted
            } else {
                Kind::Replaced
            };
            return self.push(text, range, kind);
        }
        let mut parts = text.split(BEGIN);
        self.push(parts.next().unwrap(), range.clone(), Kind::Inserted);
        for part in parts {
            let (head, rest) = part.split_once(HEAD).expect("mark head");
            let (body, tail) = rest.split_once(CLOSE).expect("mark end");
            let mut fields = head.split(':');
            let mut number = || fields.next().unwrap().parse::<usize>().unwrap();
            let (from, size) = (number(), number());
            let kind = if head.ends_with('c') {
                Kind::Copied
            } else {
                Kind::Replaced
            };
            self.push(body, from..from + size, kind);
            self.push(tail, range.clone(), Kind::Inserted);
        }
    }

    pub fn finish(self) -> (String, Origin) {
        (self.out, Origin(self.pieces))
    }
}

/// Apply edits that are sorted by position and do not overlap.
pub fn apply(source: &str, edits: &[(usize, usize, String)]) -> (String, Origin) {
    let mut out = Rewrite::new(source);
    let mut last = 0;
    for (start, end, text) in edits {
        out.copy(last..*start);
        out.replace(*start..*end, text);
        last = *end;
    }
    out.copy(last..source.len());
    out.finish()
}

/// The `text` of an edit without the marks of its copied parts.
pub fn plain(source: &str, text: &str) -> String {
    let mut out = Rewrite::new(source);
    out.replace(0..0, text);
    out.out
}

impl Origin {
    /// A text that no pass changed.
    pub fn same(source: &str) -> Self {
        Self::whole(source.len(), 0, 0)
    }

    fn whole(len: usize, at: usize, from: usize) -> Self {
        Self(vec![Piece {
            at,
            len,
            from,
            size: len,
            kind: Kind::Copied,
        }])
    }

    /// The origin of a text whose passes kept no record: everything between
    /// the common start and the common end was replaced as one.
    pub fn between(generated: &str, original: &str) -> Self {
        let same = |a: &mut dyn Iterator<Item = (char, char)>| {
            a.take_while(|(x, y)| x == y)
                .map(|(x, _)| x.len_utf8())
                .sum::<usize>()
        };
        let head = same(&mut generated.chars().zip(original.chars()));
        let tail = same(
            &mut generated[head..]
                .chars()
                .rev()
                .zip(original[head..].chars().rev()),
        );
        let mut out = Rewrite::new(original);
        out.copy(0..head);
        out.push(
            &generated[head..generated.len() - tail],
            head..original.len() - tail,
            Kind::Replaced,
        );
        out.copy(original.len() - tail..original.len());
        out.finish().1
    }

    /// Encode one pass for compiler/origin.shiki.
    #[cfg(not(target_family = "wasm"))]
    pub fn encode(&self) -> String {
        self.0
            .iter()
            .map(|p| match p.kind {
                Kind::Copied => format!("c{}:{}", p.len, p.from),
                Kind::Replaced => format!("r{}:{}:{}", p.len, p.from, p.size),
                Kind::Inserted => format!("i{}", p.len),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The passes of the self-hosted compiler as `compiler/origin.shiki`
    /// writes them. `None` when they do not describe these texts.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub fn parse(text: &str, generated: &str, original: &str) -> Option<Self> {
        let mut total = Self::same(original);
        let mut length = original.len();
        for pass in text.split('|').filter(|pass| !pass.is_empty()) {
            let mut pieces = Vec::new();
            let mut at = 0;
            let mut near = 0;
            for item in pass.split(' ') {
                let mut fields = item.get(1..)?.split(':').map(str::parse::<usize>);
                let len = fields.next()?.ok()?;
                let (from, size, kind) = match item.as_bytes()[0] {
                    b'c' => (fields.next()?.ok()?, len, Kind::Copied),
                    b'r' => (fields.next()?.ok()?, fields.next()?.ok()?, Kind::Replaced),
                    b'i' => (near, 0, Kind::Inserted),
                    _ => return None,
                };
                if from.checked_add(size)? > length {
                    return None;
                }
                near = from + size;
                pieces.push(Piece {
                    at,
                    len,
                    from,
                    size,
                    kind,
                });
                at = at.checked_add(len)?;
            }
            total = Self(pieces).after(&total);
            length = at;
        }
        // Every piece must start and end between characters of both texts,
        // and a copy must be one.
        let fits = total.0.iter().all(|p| {
            let made = generated.get(p.at..p.at + p.len);
            let written = original.get(p.from..p.from + p.size);
            made.is_some() && written.is_some() && (p.kind != Kind::Copied || made == written)
        });
        (length == generated.len() && fits).then_some(total)
    }

    /// The origin of this text in the text before an earlier pass.
    pub fn after(&self, earlier: &Self) -> Self {
        let mut out = Vec::new();
        for p in &self.0 {
            if p.kind != Kind::Copied {
                let range = earlier.locate(p.from..p.from + p.size);
                out.push(Piece {
                    from: range.start,
                    size: range.len(),
                    ..*p
                });
                continue;
            }
            for q in earlier.within(p.from..p.from + p.len) {
                let a = p.from.max(q.at);
                let b = (p.from + p.len).min(q.at + q.len);
                let exact = q.kind == Kind::Copied;
                out.push(Piece {
                    at: p.at + (a - p.from),
                    len: b - a,
                    from: if exact { q.from + (a - q.at) } else { q.from },
                    size: if exact { b - a } else { q.size },
                    kind: q.kind,
                });
            }
        }
        Self(out)
    }

    /// The source range that `range` of this text is a copy of, if one piece
    /// holds all of it.
    pub fn copied_from(&self, range: Range<usize>) -> Option<Range<usize>> {
        let [p] = self.within(range.clone()) else {
            return None;
        };
        let inside = p.kind == Kind::Copied
            && !range.is_empty()
            && p.at <= range.start
            && range.end <= p.at + p.len;
        inside.then(|| p.from + (range.start - p.at)..p.from + (range.end - p.at))
    }

    /// The first copy in this text of `range` of the source.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub fn copy_of(&self, range: Range<usize>) -> Option<Range<usize>> {
        let p = self.0.iter().find(|p| {
            p.kind == Kind::Copied
                && !range.is_empty()
                && p.from <= range.start
                && range.end <= p.from + p.len
        })?;
        Some(p.at + (range.start - p.from)..p.at + (range.end - p.from))
    }

    fn within(&self, range: Range<usize>) -> &[Piece] {
        let first = self.0.partition_point(|p| p.at + p.len <= range.start);
        let last = self.0.partition_point(|p| p.at < range.end);
        &self.0[first.min(last)..last]
    }

    // The smallest range of the source that holds all that `range` was made
    // of. A part between two inserted texts can be out of order.
    fn locate(&self, range: Range<usize>) -> Range<usize> {
        let parts = self
            .within(range.clone())
            .iter()
            .filter(|p| p.kind != Kind::Inserted)
            .map(|p| {
                if p.kind == Kind::Replaced {
                    return p.from..p.from + p.size;
                }
                let a = range.start.max(p.at);
                let b = range.end.min(p.at + p.len);
                p.from + (a - p.at)..p.from + (b - p.at)
            });
        if let Some(found) = parts.reduce(|a, b| a.start.min(b.start)..a.end.max(b.end)) {
            return found;
        }
        // Only inserted text, or an empty range.
        let near = self.0.partition_point(|p| p.at + p.len <= range.start);
        match self.0.get(near).or(self.0.last()) {
            Some(p) if p.kind == Kind::Copied => {
                let at = p.from + range.start.saturating_sub(p.at).min(p.len);
                at..at
            }
            Some(p) => p.from..p.from + p.size,
            None => 0..0,
        }
    }

    /// The written place of a span of the generated text. Blanks at its ends
    /// were copied beside the highlighted text, not with it.
    pub fn span(&self, generated: &str, original: &str, span: Span) -> Span {
        let start = generated.floor_char_boundary(span.start.min(generated.len()));
        let end = generated
            .ceil_char_boundary(span.end.min(generated.len()))
            .max(start);
        let text = &generated[start..end];
        let blank = text.len() - text.trim_start().len();
        let mut found =
            self.locate(start + blank..(start + text.trim_end().len()).max(start + blank));
        let inner = &original[found.clone()];
        if !inner.trim().is_empty() {
            found.start += inner.len() - inner.trim_start().len();
            found.end = found.start + inner.trim().len();
        }
        Span {
            start: found.start,
            end: found.end,
            ..span
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(origin: &Origin, generated: &str, written: &str, part: std::ops::Range<usize>) -> String {
        let span = Span {
            file: 0,
            start: part.start,
            end: part.end,
        };
        let span = origin.span(generated, written, span);
        written[span.start..span.end].to_owned()
    }

    #[test]
    fn passes_compose_by_position() {
        // f"🙂 {z}" becomes a sum; then `z / z` moves into a block.
        let written = "(f\"🙂 {z}\", z / z)";
        let first = "((\"🙂 \" + (z).to_string() + \"\"), z / z)";
        let passes = "c1:0 i1 r7:1:8 i4 c1:9 i16 r2:10:2 i1 c8:12";
        let origin = Origin::parse(passes, first, written).unwrap();
        let find = |text: &str, part: &str| {
            let start = text.find(part).unwrap();
            start..start + part.len()
        };
        assert_eq!(at(&origin, first, written, find(first, "z)")), "z");
        assert_eq!(at(&origin, first, written, find(first, "(z)")), "z");
        assert_eq!(at(&origin, first, written, find(first, "z / z")), "z / z");
        assert_eq!(
            origin
                .span(
                    first,
                    written,
                    Span {
                        file: 0,
                        start: first.len() - 6,
                        end: first.len() - 1
                    }
                )
                .start,
            14
        );
        // The whole sum is the interpolated string.
        assert_eq!(
            at(&origin, first, written, 1..first.find("), z").unwrap() + 1),
            "f\"🙂 {z}\""
        );
        let start = first.len() - 6;
        let moved = format!("{{ {} }}", copied(first, start..start + 5));
        let (second, next) = apply(first, &[(start, start + 5, moved)]);
        assert!(second.ends_with(", { z / z })"), "{second}");
        let both = next.after(&origin);
        let start = second.len() - 8;
        assert_eq!(at(&both, &second, written, start..start + 5), "z / z");
        assert_eq!(at(&both, &second, written, start - 2..start + 7), "z / z");
        assert_eq!(at(&both, &second, written, find(&second, "🙂")), "f\"🙂 {");
    }

    #[test]
    fn foreign_records_are_refused() {
        assert!(Origin::parse("c3:0", "abcd", "abcd").is_none());
        assert!(Origin::parse("c4:1", "abcd", "abcd").is_none());
        assert!(Origin::parse("x4:0", "abcd", "abcd").is_none());
        assert!(Origin::parse("", "abcd", "abcd").is_some());
        // A pass which could not mark its source.
        assert!(Origin::parse("?", "abcd", "abcd").is_none());
        assert!(Origin::parse("c4:0|?", "abcd", "abcd").is_none());
        // Pieces inside of a character, of either text and in any pass.
        assert!(Origin::parse("c3:0", "日", "日").is_some());
        assert!(Origin::parse("c1:1", "x", "日").is_none());
        assert!(Origin::parse("r1:1:2", "x", "日").is_none());
        assert!(Origin::parse("r1:0:1", "x", "日").is_none());
        assert!(Origin::parse("r1:0:3 i2", "日", "日").is_none());
        assert!(Origin::parse("c3:0|c1:1", "x", "日").is_none());
        // A copy of another text, and a length that no text has.
        assert!(Origin::parse("c1:0", "x", "y").is_none());
        assert!(Origin::parse(&format!("i{} i2", usize::MAX), "x", "x").is_none());
        // Each pass has a length here, but the places of two passes together
        // are more than a `usize` holds.
        let far = usize::MAX - 6;
        let text = format!("i{far} c5:0|i{far} c3:{}", far + 2);
        assert!(Origin::parse(&text, "abcde", "abcde").is_none());
        // The text has the marks itself, so it cannot be marked.
        let source = format!("a{BEGIN}b");
        let (out, origin) = apply(&source, &[(0, 1, "xy".into())]);
        assert_eq!(out, format!("xy{BEGIN}b"));
        assert_eq!(at(&origin, &out, &source, 0..1), "a");
    }
}
