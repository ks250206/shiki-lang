// Byte offsets survive every accepted line ending. The CLI displays
// one-based Unicode scalar columns, while LSP counts UTF-16 code units.
pub(crate) fn line_starts(text: &str) -> impl Iterator<Item = usize> + '_ {
    std::iter::once(0).chain(text.bytes().enumerate().filter_map(move |(i, byte)| {
        let newline = byte == b'\n' || byte == b'\r' && text.as_bytes().get(i + 1) != Some(&b'\n');
        newline.then_some(i + 1)
    }))
}

pub(crate) fn line_prefix(text: &str, byte: usize) -> (usize, &str) {
    // A synthetic span of generated code (ADR 0108) lies past the end, and
    // a stale offset may split a character: use the nearest earlier one.
    let mut byte = byte.min(text.len());
    while !text.is_char_boundary(byte) {
        byte -= 1;
    }
    let (line, offset) = line_starts(text)
        .take_while(|&i| i <= byte)
        .enumerate()
        .last()
        .unwrap();
    (line, &text[offset..byte])
}

pub(crate) fn line_column(source: &str, byte: usize) -> (usize, usize) {
    let (row, prefix) = line_prefix(source, byte);
    (row + 1, prefix.chars().count() + 1)
}

/// The line starts of one source text, computed on the first lookup, for
/// many positions in it: each lookup is then a binary search rather than a
/// scan from the start, so reporting every error of a large file stays
/// linear (ADR 0212). The answers are those of [`line_prefix`].
pub(crate) struct Lines<'a> {
    pub(crate) text: &'a str,
    /// The line starts, and whether every line ends with a line feed (no
    /// lone carriage return starts a line).
    starts: std::cell::OnceCell<(Vec<usize>, bool)>,
}

impl<'a> Lines<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            starts: std::cell::OnceCell::new(),
        }
    }

    fn starts(&self) -> &[usize] {
        &self.index().0
    }

    fn index(&self) -> &(Vec<usize>, bool) {
        self.starts.get_or_init(|| {
            let starts: Vec<usize> = line_starts(self.text).collect();
            let newlines = self.text.bytes().filter(|&b| b == b'\n').count();
            let plain = newlines + 1 == starts.len();
            (starts, plain)
        })
    }

    pub(crate) fn prefix(&self, byte: usize) -> (usize, &'a str) {
        let text = self.text;
        let mut byte = byte.min(text.len());
        while !text.is_char_boundary(byte) {
            byte -= 1;
        }
        let starts = self.starts();
        let line = starts.partition_point(|&start| start <= byte) - 1;
        (line, &text[starts[line]..byte])
    }

    pub(crate) fn line_column(&self, byte: usize) -> (usize, usize) {
        let (row, prefix) = self.prefix(byte);
        (row + 1, prefix.chars().count() + 1)
    }

    /// The zero-based `row`-th item of `str::lines`.
    pub(crate) fn row(&self, row: usize) -> Option<&'a str> {
        let (text, (starts, plain)) = (self.text, self.index());
        // A lone carriage return starts a line here but not in `str::lines`.
        if !plain {
            return text.lines().nth(row);
        }
        let start = *starts.get(row)?;
        if start == text.len() {
            return None;
        }
        let end = starts.get(row + 1).map_or(text.len(), |&next| next - 1);
        let line = &text[start..end];
        Some(line.strip_suffix('\r').unwrap_or(line))
    }
}
