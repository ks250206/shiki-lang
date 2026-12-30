//! `shiki test --target jit` for programs that only the self-hosted compiler
//! lowers, such as `Soa[T]` and a struct update from defaults (#1070).
//!
//! `shiki_interpreter::ir` lowers the tests itself where it can. For the
//! rest, `run --target jit` has the Core emitter, which lowers what `main`
//! reaches. This module gives it a hidden `main` that refers to every test,
//! and translates places between the written text, which the emitter reads,
//! and the text of the seed checker, which made the test plan.
use crate::{LoadReport, backend, frontend, host_source, pipeline};
use shiki_interpreter::ir::{self, Unsupported, opt};
use shiki_interpreter::native_codegen::jit::{self, Jit, Rejection};
use shiki_syntax::{Diagnostic, Kind, Program, Span};
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// The file name of the hidden `main`, which nothing can report.
const ROOT: &str = "<tests>";

/// Whether another lowering may accept what `u` refused. Modifiers and
/// contracts change what a function promises or how it runs, and this
/// target does not support them in tests: they stay refused.
fn retry(u: &Unsupported) -> bool {
    !matches!(u.feature, "function modifiers" | "contract")
}

/// Compiled tests with the files of their Core program.
pub struct Tests {
    pub jit: Jit,
    pub places: Places,
}

/// Between the files of a Core program and those of the loaded package. Both
/// have the text as written.
pub struct Places {
    /// The file in the package of each Core file, unless it is generated.
    files: Vec<Option<usize>>,
    /// How a frame names the entry module, which has no name for the user.
    entry: String,
}

impl Places {
    /// `sent` is what the emitter read, after the hidden root. The root of a
    /// package has the path of its entry, so a path alone names no file.
    fn new(core: &Sources, sent: &Sources, written: &Sources, entry: &str) -> Self {
        let file = |(path, text): &(String, String)| {
            sent.iter().skip(1).zip(written).position(|(s, w)| {
                s.0 == *path
                    && (s.1 == *text || text.split(host_source::APPENDED).next() == Some(&w.1))
            })
        };
        Self {
            files: core.iter().map(file).collect(),
            entry: format!("{entry}."),
        }
    }

    fn core(&self, span: Span) -> Option<Span> {
        let file = self.files.iter().position(|f| *f == Some(span.file))?;
        Some(Span { file, ..span })
    }

    fn written(&self, span: Span) -> Option<Span> {
        let file = (*self.files.get(span.file)?)?;
        Some(Span { file, ..span })
    }

    /// The function of the test whose name is written at `span`.
    pub fn entry(&self, jit: &Jit, span: Span) -> Option<ir::FnId> {
        jit.test_entry_at(self.core(span)?)
    }

    /// A failure of a test at its written place. `test` stands for a place
    /// in generated code.
    pub fn locate(&self, mut d: Diagnostic, test: Span) -> Diagnostic {
        d.span = self.written(d.span).unwrap_or(test);
        if let Some(bt) = &mut d.backtrace {
            bt.frames.retain_mut(|f| {
                let place = self.written(f.span);
                f.span = place.unwrap_or(f.span);
                if let Some(name) = f.function.strip_prefix(&self.entry) {
                    f.function = name.to_owned();
                }
                place.is_some()
            });
        }
        d
    }
}

/// Compile the tests of `program`, which the lowering of the interpreter
/// refused with `u`. An error is a refusal of the emitter at its written
/// place. Without one, `u` stays the reason: the emitter is not available, or
/// cannot name a test.
pub fn compile(
    program: &Program,
    report: &LoadReport,
    u: &Unsupported,
) -> Result<Tests, Option<Diagnostic>> {
    if !retry(u) {
        return Err(None);
    }
    let written = &report.original;
    let mut tests = Vec::new();
    for f in program.functions.iter().filter(|f| f.test) {
        let span = report.original_span(f.name.span).ok_or(None)?;
        let text = written.get(span.file).map(|(_, text)| text);
        let name = text.and_then(|text| text.get(span.start..span.end));
        tests.push((span, name.ok_or(None)?));
    }
    let (sources, keys) = package(report, &tests).ok_or(None)?;
    // Only a place that the user wrote says more than `u` does.
    let refused = |feature: &str, span: Option<Span>| {
        let span = span.filter(|s| {
            let text = written.get(s.file).map(|(_, text)| text);
            s.start < s.end && text.is_some_and(|text| text.get(s.start..s.end).is_some())
        })?;
        Some(pipeline::jit_refusal(feature, span))
    };
    let mut package = backend::numeric_core(&sources, &keys).map_err(|d| {
        // The hidden root comes before the files of the package.
        let file = d.span.file.checked_sub(1);
        let span = file.map(|file| Span { file, ..d.span });
        let unsupported = d.code == "SHK-B001";
        unsupported.then(|| refused(&d.message, span)).flatten()
    })?;
    let config = opt::OptConfig::from_env().map_err(|_| None)?;
    let verified = opt::verify_native(&mut package.core, &config).map_err(|_| None)?;
    let places = Places::new(&package.sources, &sources, written, &keys[1]);
    let spans: Option<HashSet<_>> = tests.iter().map(|(span, _)| places.core(*span)).collect();
    let jit = jit::compile_verified_tests(&verified, &spans.ok_or(None)?).map_err(|e| match e {
        Rejection::Unsupported(u) => refused(u.feature, places.written(u.span)),
        Rejection::Backend(_) => None,
    })?;
    let complete = tests
        .iter()
        .all(|(span, _)| places.entry(&jit, *span).is_some());
    if complete {
        Ok(Tests { jit, places })
    } else {
        Err(None)
    }
}

type Sources = Vec<(String, String)>;

/// The written package below a hidden entry. A test is private, so its own
/// module gets a function that refers to it, after all of its text. A
/// reference makes the test reachable without performing its effects.
fn package(report: &LoadReport, tests: &[(Span, &str)]) -> Option<(Sources, Vec<String>)> {
    // With vectors, the emitter reads the text after their lowering.
    let mut sources = report
        .simd_sources
        .as_ref()
        .unwrap_or(&report.original)
        .clone();
    let mut keys = report.modules.clone();
    // The keys of modules that no import names, such as a prelude, are last.
    if keys.len() < sources.len() {
        return None;
    }
    keys.truncate(sources.len());
    let mut edges = match keys[0].split_once('\0') {
        Some((_, edges)) => edges.to_owned(),
        None => String::new(),
    };
    keys[0] = frontend::entry_name(&sources[0].1);
    let mut used = BTreeSet::new();
    for (_, text) in &sources {
        for token in shiki_syntax::lex_recovering(text).0 {
            if token.kind == Kind::Ident {
                used.insert(token.text(text).to_owned());
            }
        }
    }
    let fresh = |base: &str| {
        let mut names = (0..).map(|i| format!("{base}{i}"));
        names.find(|name| !used.contains(name)).unwrap()
    };
    let (entry, alias) = (fresh("__shiki_tests"), fresh("__shiki_package"));
    let mut modules = BTreeMap::<usize, Vec<&str>>::new();
    for (span, name) in tests {
        modules.entry(span.file).or_default().push(name);
    }
    // The entry comes first: a package can have modules it does not import.
    modules.entry(0).or_default();
    let mut imports = String::new();
    let mut calls = String::new();
    let mut packages = BTreeSet::new();
    for (file, names) in modules {
        let key = keys.get(file)?.split('\0').next()?;
        let path = match key.strip_prefix('#').map(|k| k.split_once('.')) {
            None => key.to_owned(),
            Some(owned) => {
                let (id, module) = owned?;
                if packages.insert(id.to_owned()) {
                    let comma = if edges.is_empty() { "" } else { "," };
                    edges += &format!("{comma}:{alias}_{id}={id}");
                }
                match module {
                    "lib" => format!("{alias}_{id}"),
                    _ => format!("{alias}_{id}.{module}"),
                }
            }
        };
        imports += &format!("import {path} as m{file}\n");
        if names.is_empty() {
            continue;
        }
        calls += &format!("  m{file}.{entry}()\n");
        let text = &mut sources[file].1;
        text.push_str(host_source::APPENDED);
        *text += &format!("pub fn {entry}() {{\n");
        for name in names {
            *text += &format!("  let _ = {name}\n");
        }
        text.push_str("}\n");
    }
    sources.insert(
        0,
        (ROOT.into(), format!("{imports}\nfn main() {{\n{calls}}}\n")),
    );
    keys.insert(0, format!("@\0{edges}"));
    Some((sources, keys))
}
