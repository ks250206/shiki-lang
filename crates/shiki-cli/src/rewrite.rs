//! Where the text that the frozen frontend reads was written. Each host pass
//! before the parser records what it replaced, so that an editor can send its
//! cursor through all of them and read the answer back in its own text.
use crate::origin::Origin;
use shiki_syntax::{Kind, Span, Token};
use std::ops::Range;

/// The replacements of one pass, in order. The text between them is the same.
type Edits = Vec<(Range<usize>, Range<usize>)>;

#[derive(Clone, Debug, Default)]
struct Step {
    edits: Edits,
    /// What the pass recorded itself. It also knows the names that the pass
    /// moved or copied twice, which the comparison of two texts cannot tell.
    origin: Option<Origin>,
}

#[derive(Clone, Debug, Default)]
pub struct Rewrite {
    steps: Vec<Step>,
}

impl Step {
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    fn forward(&self, at: usize) -> usize {
        let origin = self.origin.as_ref();
        if let Some(found) = origin.and_then(|o| o.copy_of(at..at + 1)) {
            return found.start;
        }
        let before = self.edits.partition_point(|(old, _)| old.start <= at);
        match before.checked_sub(1).map(|i| &self.edits[i]) {
            Some((old, new)) if at < old.end => new.start,
            Some((old, new)) => new.end + (at - old.end),
            None => at,
        }
    }
}

impl Rewrite {
    /// Replace each range of `source`. Ranges must not overlap. Those that
    /// start at the same offset apply in the given order.
    pub fn apply(&mut self, source: &mut String, mut edits: Vec<(Range<usize>, String)>) {
        if edits.is_empty() {
            return;
        }
        edits.sort_by_key(|(old, _)| old.start);
        let mut out = String::with_capacity(source.len() + edits.len() * 20);
        let mut step = Edits::with_capacity(edits.len());
        let mut last = 0;
        for (old, text) in edits {
            out.push_str(&source[last..old.start]);
            let start = out.len();
            out.push_str(&text);
            last = old.end;
            step.push((old, start..out.len()));
        }
        out.push_str(&source[last..]);
        *source = out;
        self.steps.push(Step {
            edits: step,
            origin: None,
        });
    }

    /// Record a pass that returns its new text and the origin of its parts.
    pub fn trace(&mut self, old: &str, new: &str, origin: &Origin) {
        if old != new {
            self.compare(old, new);
            self.steps.last_mut().expect("a new step").origin = Some(origin.clone());
        }
    }

    /// Record a pass that only returns its new text. Tokens that both texts
    /// have in the same order keep their place.
    pub fn compare(&mut self, old: &str, new: &str) {
        if old == new {
            return;
        }
        let words = |text: &str| -> Vec<Token> {
            let mut tokens = shiki_syntax::lex_recovering(text).0;
            tokens.retain(|t| !matches!(t.kind, Kind::Trivia | Kind::Newline | Kind::Eof));
            tokens
        };
        let (a, b) = (words(old), words(new));
        let same = |i: usize, j: usize| a[i].text(old) == b[j].text(new);
        let least = a.len().min(b.len());
        let head = (0..least).take_while(|&i| same(i, i)).count();
        let tail = (1..=least - head)
            .take_while(|&i| same(a.len() - i, b.len() - i))
            .count();
        let (rows, columns) = (a.len() - head - tail, b.len() - head - tail);
        let mut pairs: Vec<_> = (0..head).map(|i| (i, i)).collect();
        // A longest common subsequence, unless its table would be too large.
        if rows.saturating_mul(columns) <= 1 << 22 {
            let mut length = vec![0u32; (rows + 1) * (columns + 1)];
            let at = |i: usize, j: usize| i * (columns + 1) + j;
            for i in (0..rows).rev() {
                for j in (0..columns).rev() {
                    length[at(i, j)] = if same(head + i, head + j) {
                        length[at(i + 1, j + 1)] + 1
                    } else {
                        length[at(i + 1, j)].max(length[at(i, j + 1)])
                    };
                }
            }
            let (mut i, mut j) = (0, 0);
            while i < rows && j < columns {
                if same(head + i, head + j) {
                    pairs.push((head + i, head + j));
                    (i, j) = (i + 1, j + 1);
                } else if length[at(i + 1, j)] >= length[at(i, j + 1)] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
        pairs.extend((1..=tail).rev().map(|i| (a.len() - i, b.len() - i)));
        let mut step = Edits::new();
        let mut last = (0, 0);
        let mut starts: Vec<_> = pairs.iter().map(|&(i, j)| (a[i].span, b[j].span)).collect();
        let end = |text: &str| Span {
            file: 0,
            start: text.len(),
            end: text.len(),
        };
        starts.push((end(old), end(new)));
        for (x, y) in starts {
            if old[last.0..x.start] != new[last.1..y.start] {
                step.push((last.0..x.start, last.1..y.start));
            }
            last = (x.end, y.end);
        }
        self.steps.push(Step {
            edits: step,
            origin: None,
        });
    }

    /// The offset in the new text of the token that starts at `at`, or that
    /// has `at` inside.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub fn forward(&self, mut at: usize) -> usize {
        for step in &self.steps {
            at = step.forward(at);
        }
        at
    }

    /// The span in the new text of a token of the old text.
    #[cfg_attr(target_family = "wasm", allow(dead_code))]
    pub fn forward_span(&self, span: Span) -> Span {
        let (mut start, mut end) = (span.start, span.end);
        let mut last = span.end.saturating_sub(1).max(span.start);
        for step in &self.steps {
            if let Some(found) = step.origin.as_ref().and_then(|o| o.copy_of(start..end)) {
                (start, end) = (found.start, found.end);
                last = end - 1;
                continue;
            }
            (start, last) = (step.forward(start), step.forward(last));
            // A replaced token ends where its replacement ends.
            let before = step.edits.partition_point(|(old, _)| old.start < end);
            if let Some((old, new)) = before.checked_sub(1).map(|i| &step.edits[i]) {
                end = new.end + end.saturating_sub(old.end);
            }
        }
        Span {
            start,
            end: end.max(last),
            ..span
        }
    }

    /// The span in the old text, or `None` for text that a pass added. The
    /// name that replaced a whole token stands for that token.
    pub fn back(&self, mut span: Span) -> Option<Span> {
        for Step {
            edits: step,
            origin,
        } in self.steps.iter().rev()
        {
            let exact = origin
                .as_ref()
                .and_then(|o| o.copied_from(span.start..span.end));
            if let Some(found) = exact {
                (span.start, span.end) = (found.start, found.end);
                continue;
            }
            let before = step.partition_point(|(_, new)| new.start <= span.start);
            let first = before.checked_sub(1).map(|i| &step[i]);
            let start = match first {
                Some((old, new)) if span.start < new.end => {
                    // Inside: only the whole replacement has a counterpart.
                    if span.end <= new.end
                        && (old.is_empty() || (span.start, span.end) != (new.start, new.end))
                    {
                        return None;
                    }
                    old.start
                }
                Some((old, new)) => old.end + (span.start - new.end),
                None => span.start,
            };
            let before = step.partition_point(|(_, new)| new.start < span.end);
            let end = match before.checked_sub(1).map(|i| &step[i]) {
                Some((old, new)) => old.end + span.end.saturating_sub(new.end),
                None => span.end,
            };
            span.start = start;
            span.end = end.max(start);
        }
        Some(span)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, word: &str) -> Span {
        let start = text.rfind(word).unwrap();
        Span {
            file: 0,
            start,
            end: start + word.len(),
        }
    }

    #[test]
    fn spans_survive_every_step_in_both_directions() {
        let old = "import geo.{Cell}\nfn f(_: Int, _: Int, x: Int) { Cell.new(x) } // é";
        let mut text = old.to_owned();
        let mut rewrite = Rewrite::default();
        let (cell, end) = (at(old, "Cell").start, old.find('}').unwrap() + 1);
        let ignored = old.find('_').unwrap();
        rewrite.apply(
            &mut text,
            vec![
                (cell..cell, "alias.".into()),
                (ignored..ignored + 1, "_ignored1".into()),
                (end..end, "; import geo as alias".into()),
            ],
        );
        let lowered = text.replace("alias.Cell.new(x)", "{ let y = alias.Cell.new(x); y }");
        rewrite.compare(&text, &lowered);
        for word in ["Cell", "new", "x", "f", "é", "import geo.{Cell}"] {
            let (a, b) = (at(old, word), at(&lowered, word));
            assert_eq!(rewrite.back(b), Some(a), "{word}");
            assert_eq!(rewrite.forward_span(a), b, "{word}");
            assert_eq!(rewrite.forward(a.start), b.start, "{word}");
        }
        let renamed = at(&lowered, "_ignored1");
        assert_eq!(
            rewrite.back(renamed).map(|s| (s.start, s.end)),
            Some((ignored, ignored + 1))
        );
        assert_eq!(rewrite.forward(ignored), renamed.start);
        for added in ["alias", "ignored1", "let y", "import geo as alias"] {
            assert_eq!(rewrite.back(at(&lowered, added)), None, "{added}");
        }
        // An added prefix belongs to the expression that contains it.
        assert_eq!(
            rewrite.back(at(&lowered, "alias.Cell.new")),
            Some(at(old, "Cell.new"))
        );
    }

    // Two texts alone do not tell which `b` was moved.
    #[test]
    fn a_recorded_pass_keeps_moved_names() {
        let old = "(a, b) = (b, a)";
        let mut out = crate::origin::Rewrite::new(old);
        out.insert("{ let t = ");
        out.copy(10..11);
        out.insert("; b = ");
        out.copy(13..14);
        out.insert(" }");
        let (new, origin) = out.finish();
        let mut rewrite = Rewrite::default();
        rewrite.trace(old, &new, &origin);
        let span = |start: usize| Span {
            file: 0,
            start,
            end: start + 1,
        };
        let (b, a) = (new.find("= b").unwrap() + 2, new.rfind('a').unwrap());
        for (written, made) in [(10, b), (13, a)] {
            assert_eq!(rewrite.back(span(made)), Some(span(written)));
            assert_eq!(rewrite.forward_span(span(written)), span(made));
            assert_eq!(rewrite.forward(written), made);
        }
        assert_eq!(rewrite.back(span(new.find('t').unwrap())), None);
    }

    #[test]
    fn an_unchanged_text_has_no_steps() {
        let mut text = "fn f() {}".to_owned();
        let mut rewrite = Rewrite::default();
        rewrite.apply(&mut text, vec![]);
        rewrite.compare(&text, &text);
        assert!(rewrite.steps.is_empty());
    }
}
