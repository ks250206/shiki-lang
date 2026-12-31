//! The updates which the native plan leaves with a second owner (ADR 0486).
//!
//! The emitter records them while it builds for `--explain`, and the notes of
//! ADR 0105 take them after the build is published. The names of files in Core
//! leave out their directory, so only the number of a file identifies it.
use shiki_interpreter::native_abi::{Pin, pins};
use shiki_syntax::Span;
use std::cell::RefCell;

/// A position in a source file.
#[derive(Clone, PartialEq)]
pub(crate) struct Place {
    /// The number of the file in Core, as in the snapshot of the driver.
    pub file: usize,
    pub start: usize,
    pub end: usize,
    pub line: usize,
    pub column: usize,
}

pub(crate) struct Entry {
    pub update: Place,
    /// Such as `q.push(..)`, or `rs[0].items` for an assignment.
    pub label: String,
    /// The name of the collection at the update.
    pub variable: String,
    pub read: Place,
    /// Such as `s.items`, and the container `s` that the pin names.
    pub source: String,
    pub container: String,
    pub next: Option<Place>,
}

thread_local! {
    static PINS: RefCell<Vec<Entry>> = const { RefCell::new(vec![]) };
}

pub(crate) fn take() -> Vec<Entry> {
    PINS.take()
}

/// Called by the emitter for a user program. Notes are advice, so a program
/// which has no plan simply has none here.
pub(crate) fn record(program: &shiki_interpreter::ir::Verified<'_>, sources: &[(String, String)]) {
    PINS.take();
    if !super::explains() {
        return;
    }
    let found = pins(program).unwrap_or_default();
    PINS.set(found.iter().filter_map(|p| entry(p, sources)).collect());
}

fn place(at: Span, sources: &[(String, String)]) -> Option<Place> {
    let text = &sources.get(at.file)?.1;
    text.get(at.start..at.end)?;
    let (line, column) = crate::lines::line_column(text, at.start);
    Some(Place {
        file: at.file,
        start: at.start,
        end: at.end,
        line,
        column,
    })
}

/// The start of the path expression that ends at `end`: names, `.` and
/// balanced brackets, such as `self.rows[i + 1].items`.
fn path_start(text: &str, end: usize) -> usize {
    let mut depth = 0usize;
    let mut start = end;
    for (i, c) in text[..end].char_indices().rev() {
        match c {
            ']' | ')' => depth += 1,
            '[' | '(' if depth > 0 => depth -= 1,
            '\n' => break,
            _ if depth > 0 => {}
            c if c.is_alphanumeric() || c == '_' || c == '.' => {}
            _ => break,
        }
        start = i;
    }
    start
}

/// `s` of `s.items`, and `rs` of `rs[i]`.
fn container(source: &str) -> &str {
    if source.ends_with(']') {
        let mut depth = 0;
        for (i, c) in source.char_indices().rev() {
            match c {
                ']' => depth += 1,
                '[' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return &source[..i];
            }
        }
    }
    source.rsplit_once('.').map_or(source, |(s, _)| s)
}

fn entry(pin: &Pin, sources: &[(String, String)]) -> Option<Entry> {
    let text = &sources.get(pin.update.file)?.1;
    let update = place(pin.update, sources)?;
    let read = place(pin.read, sources)?;
    let from = &sources[pin.read.file].1;
    let source = if pin.indexed {
        // The span of an element read is its index.
        let close = from[read.end..].find(']').map(|n| read.end + n + 1)?;
        from[path_start(from, close)..close].to_owned()
    } else {
        from[read.start..read.end].to_owned()
    };
    let written = &text[update.start..update.end];
    let (label, variable) = match written.split_once('(') {
        // `rs[i].items .= push(x)` names its target on the left.
        Some((head, _)) if head.trim_start().starts_with(".=") => {
            (format!("{source} {}(..)", head.trim()), source.clone())
        }
        Some((head, _)) if head.contains('.') => {
            let name = head.rsplit_once('.').map_or(head, |(s, _)| s);
            (format!("{head}(..)"), name.to_owned())
        }
        _ => ("the assignment".to_owned(), source.clone()),
    };
    let mut owner = source.as_str();
    for _ in 0..pin.depth {
        owner = container(owner);
    }
    let container = owner.to_owned();
    // One line reads best. A longer expression is named by its position.
    let short = |s: &String| !s.is_empty() && s.len() <= 60 && !s.contains('\n');
    if ![&label, &variable, &source, &container]
        .into_iter()
        .all(short)
    {
        return None;
    }
    Some(Entry {
        next: match pin.next {
            Some(at) => Some(place(at, sources)?),
            None => None,
        },
        update,
        label,
        variable,
        read,
        source,
        container,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(text: &str, update: &str, read: &str, indexed: bool) -> (String, String, String) {
        let span = |part: &str| {
            let start = text.find(part).unwrap();
            Span {
                file: 0,
                start,
                end: start + part.len(),
            }
        };
        let pin = Pin {
            update: span(update),
            read: span(read),
            indexed,
            depth: 1,
            next: None,
        };
        let e = entry(&pin, &[("a.shiki".into(), text.into())]).unwrap();
        (e.label, e.source, e.container)
    }

    #[test]
    fn names_come_from_the_source_text() {
        let own = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            named(
                "let q = s.items\nq = q.push(f(1))",
                "q.push(f(1))",
                "s.items",
                false
            ),
            own("q.push(..)", "s.items", "s")
        );
        assert_eq!(
            named(
                "let row = self.g[(i + 1) % n]\nrow = row.push(1)",
                "row.push(1)",
                "(i + 1) % n",
                true
            ),
            own("row.push(..)", "self.g[(i + 1) % n]", "self.g")
        );
        assert_eq!(
            named("rs[i].items .= push(9)", ".= push(9)", "rs[i].items", false),
            own("rs[i].items .= push(..)", "rs[i].items", "rs[i]")
        );
    }
}
