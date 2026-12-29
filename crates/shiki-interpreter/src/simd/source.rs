//! Direct WASI re-parses a closed source package. Mirror the typed AST
//! lowering in that snapshot only. A parent consumes its children's edits,
//! retaining the source spelling of ordinary operands and imported names.
use super::*;
use std::collections::BTreeMap;

pub struct Snapshot<'a> {
    files: &'a [(String, String)],
    edits: BTreeMap<Span, String>,
    prefix: String,
}

impl<'a> Snapshot<'a> {
    pub fn new(files: &'a [(String, String)]) -> Self {
        let mut prefix = SOURCE_PREFIX.to_owned();
        while files.iter().any(|(_, s)| s.contains(&prefix)) {
            prefix.insert(0, '_');
        }
        Self {
            files,
            edits: BTreeMap::new(),
            prefix,
        }
    }

    fn take(&mut self, span: Span) -> Option<String> {
        let text = &self.files.get(span.file)?.1;
        let mut result = text.get(span.start..span.end)?.to_owned();
        let start = Span { end: 0, ..span };
        let end = Span {
            start: span.end,
            end: 0,
            ..span
        };
        while let Some((&child, _)) = self.edits.range(start..end).next_back() {
            if child.end > span.end {
                return None;
            }
            let value = self.edits.remove(&child)?;
            result.replace_range(child.start - span.start..child.end - span.start, &value);
        }
        Some(result)
    }

    pub(super) fn types(&mut self, p: &Program) {
        // The typing pass has already checked the two arguments. Neither
        // can contain brackets. Accept trivia and an optional trailing comma.
        let mut lanes = BTreeMap::new();
        visit_types_ref(p, &mut |t| {
            if let Type::Named(n, args) = t
                && n.text == "Simd"
                && let [Type::Named(lane, _), _] = args.as_slice()
            {
                lanes.insert(n.span, lane.text.clone());
            }
        });
        for (file, (_, text)) in self.files.iter().enumerate() {
            if !text.contains("Simd") {
                continue;
            }
            let mut tokens = shiki_syntax::lex_recovering(text).0.into_iter();
            while let Some(token) = tokens.next() {
                let span = Span { file, ..token.span };
                if let Some(lane) = lanes.get(&span)
                    && let Some(close) = tokens.find(|t| t.text(text) == "]")
                {
                    self.edits.insert(
                        Span {
                            end: close.span.end,
                            ..span
                        },
                        format!("Array[{lane}]"),
                    );
                }
            }
        }
    }

    pub(super) fn array(&mut self, span: Span, receiver: Span) -> Option<()> {
        let value = self.take(receiver)?;
        self.edits.insert(span, format!("({value})"));
        Some(())
    }

    pub(super) fn call(
        &mut self,
        span: Span,
        kernel: &str,
        args: &[Expr],
        negated: bool,
        assignment: Option<Span>,
    ) -> Option<()> {
        let name = kernel.strip_prefix(KERNEL_PREFIX)?;
        let mut values = Vec::new();
        let mut at = span;
        let mut head = String::new();
        if let Some(target) = assignment {
            at.start = target.start;
            let before = self.files.get(span.file)?.1.get(at.start..span.start)?;
            let op = shiki_syntax::lex(before)
                .ok()?
                .into_iter()
                .find(|t| matches!(t.text(before), "+=" | "-=" | "*=" | "/="))?;
            let place = &before[..op.span.start];
            head = format!("{place}= ");
            values.push(place.to_owned());
        }
        for a in args.iter().skip(usize::from(assignment.is_some())) {
            values.push(if a.span.file == self.files.len() {
                let ExprKind::Lit(Literal::Int(count)) = a.kind else {
                    return None;
                };
                count.to_string()
            } else {
                self.take(a.span)?
            });
        }
        if negated {
            head.push('!');
        }
        self.edits.insert(
            at,
            format!(
                "{head}{}.{SOURCE_PREFIX}{name}({})",
                self.prefix,
                values.join(", ")
            ),
        );
        Some(())
    }

    /// Keep the generated module separate so traps point to the same
    /// <simd> line and column as the interpreter and native backends.
    pub fn finish(
        self,
        kernels: &str,
        modules: &mut Vec<String>,
        mut apply: impl FnMut(usize, Vec<(usize, usize, String)>) -> Fallible<String>,
    ) -> Fallible<Vec<(String, String)>> {
        let module = format!("std.{}", self.prefix);
        let mut files = self.files.to_vec();
        let mut changes = vec![Vec::new(); files.len()];
        for (span, value) in self.edits {
            changes[span.file].push((span.start, span.end, value));
        }
        for (file, edits) in changes.iter_mut().enumerate() {
            if edits.is_empty() {
                continue;
            }
            let source = &self.files[file].1;
            let span = Span {
                file,
                start: 0,
                end: source.len(),
            };
            if edits
                .iter()
                .any(|(_, _, value)| value.contains(&self.prefix))
            {
                // A module declaration must precede its imports.
                let tokens = shiki_syntax::lex_recovering(source).0;
                let first = tokens
                    .iter()
                    .find(|t| {
                        !matches!(
                            t.kind,
                            shiki_syntax::Kind::Trivia | shiki_syntax::Kind::Newline
                        ) && t.text(source) != ";"
                    })
                    .ok_or_else(|| {
                        Diagnostic::new("SHK-B001", span, "missing SIMD module header")
                    })?;
                let pos = if first.text(source) == "module" {
                    tokens
                        .iter()
                        .skip_while(|t| t.span.start < first.span.start)
                        .find(|t| t.kind == shiki_syntax::Kind::Newline || t.text(source) == ";")
                        .map_or(source.len(), |t| t.span.end)
                } else {
                    first.span.start
                };
                // A later rewrite (e.g. default arguments) can also map
                // dbg! sites. Never shift their physical line numbers.
                edits.insert(0, (pos, pos, format!("import {module}; ")));
            }
            files[file].1 = apply(file, std::mem::take(edits))?;
        }
        modules.push(module);
        files.push((SOURCE_NAME.into(), kernels.replace("\nfn ", "\npub fn ")));
        Ok(files)
    }
}
