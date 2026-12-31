//! The parts of an emitted JavaScript module and how they become its text
//! (ADR 0483): the reachable runtime first, then the program. The Rust driver
//! and the host of the self-hosted compiler share it.
mod dependencies;
mod lex;
mod minify;
mod shake;

use std::sync::LazyLock;

/// The runtime that both emitters write their programs against.
pub static RUNTIME: LazyLock<String> = LazyLock::new(super::js_runtime);

pub struct Output {
    /// The declarations that `program` reaches, before it.
    pub runtime: String,
    pub program: String,
}

impl Output {
    /// Lines before the first generated one, which have no source position.
    pub fn runtime_lines(&self) -> usize {
        self.runtime.lines().count()
    }
}

/// `library` has whole declarations, each at the start of a line, and
/// `program` is the code that uses them. Minifying keeps one line of
/// `program` for each of its lines, for the source map.
pub fn assemble(library: &str, program: &str, minified: bool) -> Output {
    assemble_with_helpers(library, program, program, minified)
}

/// Private packet factories carry their own adapters. Only calls in the
/// emitted body select adapter modules, while the full program (including
/// factories) can reference shared declarations such as fmHypot.
pub(super) fn assemble_with_helpers(
    library: &str,
    body: &str,
    program: &str,
    minified: bool,
) -> Output {
    let (library, tracked) = dependencies::library(library, body);
    let runtime = if tracked.is_empty() {
        shake::runtime(&library, program)
    } else {
        shake::runtime(&library, &format!("{tracked}\n{program}")) + tracked
    };
    if minified {
        Output {
            runtime: minify::compact(&runtime),
            program: minify::lines(program),
        }
    } else {
        Output {
            runtime,
            program: program.to_owned(),
        }
    }
}

/// `map` from an emitter that put the whole runtime before the program, for a
/// module with `lines` of it.
pub fn remap(map: &str, lines: usize) -> std::io::Result<String> {
    // The same text in a source is escaped.
    const KEY: &str = "\"mappings\":\"";
    let whole = ";".repeat(RUNTIME.lines().count());
    map.rfind(KEY)
        .map(|at| map.split_at(at + KEY.len()))
        .and_then(|(head, mappings)| {
            let program = mappings.strip_prefix(&whole)?;
            Some(format!("{head}{}{program}", ";".repeat(lines)))
        })
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "source map does not count the JavaScript runtime",
            )
        })
}
