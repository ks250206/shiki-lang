//! Differential tests of the self-hosted Core IR reader, dumper and
//! verifier (`compiler/ir.shiki`, `compiler/dump.shiki`,
//! `compiler/verify.shiki`; ADR 0264, #493) against `shiki_interpreter::ir`.
//!
//! The shared corpus is `compiler/ir_corpus.shiki`: for each program of
//! `selfhost_ir/corpus.rs`, its `ir::dump_core` text and its `ir::verify`
//! report, one line per violation. `corpus_is_current` regenerates it from
//! the Rust builders (`SHIKI_BLESS=1` rewrites it), so the Shiki `@test`s
//! that read it and this differential test consume the same programs.
//!
//! The Shiki side reads each dump into its own Core types, prints it again
//! and verifies it. The reprint must equal the Rust dump byte for byte and
//! the report must equal the Rust report line for line: verdict, order,
//! function, declaration, block, instruction index, value, span and kind.

#[path = "selfhost_ir/corpus.rs"]
mod corpus;
#[path = "../../shiki-interpreter/tests/ir_console/mod.rs"]
mod ir_console;

use shiki_interpreter::ir::{self, Declaration, Violation, ViolationKind, dump_ty};
use shiki_syntax::Span;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

const MODULES: &[&str] = &["ir.shiki", "dump.shiki", "verify.shiki", "ir_corpus.shiki"];

fn span(s: Span) -> String {
    if s.is_synthetic() {
        "@synthetic".into()
    } else {
        format!("@{}:{}..{}", s.file, s.start, s.end)
    }
}

fn opt<T>(value: Option<T>, show: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "-".into(), show)
}

fn kind(k: &ViolationKind) -> String {
    use ViolationKind::*;
    match k {
        EntrySignatureMismatch => "EntrySignatureMismatch".into(),
        EdgeToEntry => "EdgeToEntry".into(),
        InvalidTailLoop => "InvalidTailLoop".into(),
        MissingTerminator => "MissingTerminator".into(),
        UndefinedValue => "UndefinedValue".into(),
        MissingEntry => "MissingEntry".into(),
        InvalidDeclaration => "InvalidDeclaration".into(),
        DeclarationTarget(f) => format!("DeclarationTarget(f{})", f.0),
        DuplicateDefinition => "DuplicateDefinition".into(),
        ValueOutOfRange => "ValueOutOfRange".into(),
        DominanceViolation => "DominanceViolation".into(),
        UnknownBlock(b) => format!("UnknownBlock(b{})", b.0),
        UnknownModule(m) => format!("UnknownModule(m{})", m.0),
        InvalidEnvironment(f) => format!("InvalidEnvironment(f{})", f.0),
        UnknownFunction(f) => format!("UnknownFunction(f{})", f.0),
        UnknownAdt(a) => format!("UnknownAdt(a{})", a.0),
        UnknownTrait(t) => format!("UnknownTrait(tr{})", t.0),
        InvalidRoute(e) => format!("InvalidRoute(e{})", e.0),
        HostOperationHandled(e) => format!("HostOperationHandled(e{})", e.0),
        UnknownGroup(g) => format!("UnknownGroup(g{})", g.0),
        InvalidGroup(g) => format!("InvalidGroup(g{})", g.0),
        PartialHandler(e) => format!("PartialHandler(e{})", e.0),
        InvalidClause(e) => format!("InvalidClause(e{})", e.0),
        DuplicateClause(e) => format!("DuplicateClause(e{})", e.0),
        MissingClause(e) => format!("MissingClause(e{})", e.0),
        UnknownEffect(e) => format!("UnknownEffect(e{})", e.0),
        UnknownVariant(v) => format!("UnknownVariant(#{})", v.0),
        UnknownField(f) => format!("UnknownField(.{})", f.0),
        SpanOutOfRange => "SpanOutOfRange".into(),
        OpenType => "OpenType".into(),
        UnknownTypeParam(p) => format!("UnknownTypeParam(T{})", p.0),
        OpenEffectRow => "OpenEffectRow".into(),
        TypeMismatch { expected, found } => {
            format!("TypeMismatch({}, {})", dump_ty(expected), dump_ty(found))
        }
        ArityMismatch { expected, found } => format!("ArityMismatch({expected}, {found})"),
        ShapeMismatch { expected, found } => {
            format!("ShapeMismatch({expected}, {})", dump_ty(found))
        }
        DuplicateField(f) => format!("DuplicateField(.{})", f.0),
        MissingField(f) => format!("MissingField(.{})", f.0),
        DuplicateCase(v) => format!("DuplicateCase(#{})", v.0),
        NonExhaustiveSwitch(v) => format!("NonExhaustiveSwitch(#{})", v.0),
        UndeclaredEffect(e) => format!("UndeclaredEffect(e{})", e.0),
        LocalEscape => "LocalEscape".into(),
        HandlerParams => "HandlerParams".into(),
        ResumeOutsideHandler => "ResumeOutsideHandler".into(),
        ReturnInHandler => "ReturnInHandler".into(),
        UnwindCycle => "UnwindCycle".into(),
        other => panic!("no report spelling for {other:?}"),
    }
}

/// `function declaration block index value span kind`, `-` when absent
/// (the line `verify.describe` prints).
fn violation(v: &Violation) -> String {
    let declaration = opt(v.declaration, |d| match d {
        Declaration::Module(m) => format!("m{}", m.0),
        Declaration::Trait(t) => format!("tr{}", t.0),
        Declaration::Operation(e) => format!("e{}", e.0),
        Declaration::Group(g) => format!("g{}", g.0),
        Declaration::Adt(a) => format!("a{}", a.0),
    });
    format!(
        "{} {declaration} {} {} {} {} {}",
        opt(v.function, |f| format!("f{}", f.0)),
        opt(v.block, |b| format!("b{}", b.0)),
        opt(v.instruction_index, |i| format!("i{i}")),
        opt(v.value, |x| format!("v{}", x.0)),
        span(v.span),
        kind(&v.kind)
    )
}

fn report(p: &ir::Program<ir::core::Function>) -> Vec<String> {
    match ir::verify(p) {
        Ok(_) => vec!["ok".into()],
        Err(vs) => vs.iter().map(violation).collect(),
    }
}

/// (name, dump, report) of every corpus program, from the Rust IR.
fn reference() -> Vec<(&'static str, String, Vec<String>)> {
    corpus::cases()
        .into_iter()
        .map(|(name, p)| (name, ir::dump_core(&p), report(&p)))
        .collect()
}

/// A Shiki string literal holding exactly `text`.
fn shiki_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            ' '..='~' => out.push(c),
            _ => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
        }
    }
    out.push('"');
    out
}

fn shiki_lines(out: &mut String, field: &str, lines: impl IntoIterator<Item = String>) {
    out.push_str(&format!("    {field}: [\n"));
    for line in lines {
        out.push_str(&format!("      {},\n", shiki_string(&line)));
    }
    out.push_str("    ],\n");
}

/// The text of `compiler/ir_corpus.shiki`.
fn corpus_module() -> String {
    let mut out = String::from(
        "module ir_corpus\n\n\
         // GENERATED by `SHIKI_BLESS=1 cargo test -p shiki-cli --test selfhost_ir`\n\
         // from `crates/shiki-cli/tests/selfhost_ir/corpus.rs`; do not edit.\n\
         //\n\
         // The shared Core IR corpus (ADR 0264): each program as printed by\n\
         // `shiki_interpreter::ir::dump_core`, one line per element, and the\n\
         // report of `shiki_interpreter::ir::verify` as `verify.describe`\n\
         // spells it.\n\n\
         import verify\n\n\
         pub struct Case {\n  pub name: String,\n  pub core: Array[String],\n  pub report: Array[String],\n}\n\n\
         pub fn cases() -> Array[Case] {\n  [\n",
    );
    for (name, dump, report) in reference() {
        out.push_str("    Case {\n");
        out.push_str(&format!("      name: {},\n", shiki_string(name)));
        let mut body = String::new();
        shiki_lines(&mut body, "core", dump.lines().map(String::from));
        shiki_lines(&mut body, "report", report);
        for line in body.lines() {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("    },\n");
    }
    out.push_str(
        "  ]\n}\n\n\
         // Every case read, reprinted and verified as Rust did.\n\
         @test fn every_case_matches_rust() {\n  \
         for case in cases() {\n    \
         let printed = verify.describe(case.core.join(\"\\n\") + \"\\n\")\n    \
         assert printed == case.core.push(\"--\").concat(case.report)\n  \
         }\n}\n",
    );
    out
}

fn shiki_with_stdin(args: &[&str], dir: &Path, stdin: Option<&str>) -> String {
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_shiki"))
        .args(args)
        .current_dir(dir)
        .env_remove("SHIKI_OPT_DISABLE")
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(text) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "shiki {args:?}\n{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

/// What `verify.describe` prints for a dump: the reprint, `--`, the report.
fn describe(dump: &str, report: &[String]) -> String {
    let mut out = String::from(dump);
    out.push_str("--\n");
    for line in report {
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[test]
fn corpus_is_current() {
    let path = root().join("compiler/ir_corpus.shiki");
    let text = corpus_module();
    if std::env::var_os("SHIKI_BLESS").is_some() {
        std::fs::write(&path, &text).unwrap();
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        committed == text,
        "compiler/ir_corpus.shiki is stale: run \
         `SHIKI_BLESS=1 cargo test -p shiki-cli --test selfhost_ir`"
    );
}

/// The corpus covers every verdict and every rule the Rust verifier has.
#[test]
fn corpus_covers_every_rejection() {
    let cases = reference();
    let reports: Vec<&String> = cases.iter().flat_map(|(_, _, r)| r).collect();
    assert!(cases.iter().filter(|(_, _, r)| r == &["ok"]).count() >= 8);
    for kind in [
        "EntrySignatureMismatch",
        "EdgeToEntry",
        "InvalidTailLoop",
        "MissingTerminator",
        "UndefinedValue",
        "MissingEntry",
        "DuplicateDefinition",
        "ValueOutOfRange",
        "DominanceViolation",
        "UnknownBlock(",
        "UnknownModule(",
        "InvalidEnvironment(",
        "UnknownFunction(",
        "UnknownAdt(",
        "UnknownTrait(",
        "HostOperationHandled(",
        "InvalidRoute(",
        "UnknownGroup(",
        "InvalidGroup(",
        "PartialHandler(",
        "InvalidClause(",
        "DuplicateClause(",
        "MissingClause(",
        "UnknownEffect(",
        "UnknownVariant(",
        "UnknownField(",
        "SpanOutOfRange",
        "OpenType",
        "UnknownTypeParam(",
        "OpenEffectRow",
        "TypeMismatch(",
        "ArityMismatch(",
        "ShapeMismatch(",
        "DuplicateField(",
        "MissingField(",
        "DuplicateCase(",
        "NonExhaustiveSwitch(",
        "UndeclaredEffect(",
        "LocalEscape",
    ] {
        assert!(
            reports
                .iter()
                .any(|line| line.contains(&format!(" {kind}"))),
            "no corpus case reports {kind}"
        );
    }
}

/// Split the driver's output into `(name, body)` at each line that starts
/// with `# `, so a `# ` inside a quoted name or trap text never splits a case.
fn cases_of(output: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in output.split_inclusive('\n') {
        if let Some(name) = line.strip_prefix("# ") {
            out.push((name.trim_end_matches('\n').to_owned(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
        } else {
            panic!("output before the first case: {line:?}");
        }
    }
    out
}

/// Run every corpus program through the Shiki port on `target` and
/// compare the reprint and report with the Rust IR.
fn check_corpus(target: &str) {
    let dir = tempfile::tempdir().unwrap();
    for module in MODULES {
        std::fs::copy(
            root().join("compiler").join(module),
            dir.path().join(module),
        )
        .unwrap();
    }
    std::fs::write(
        dir.path().join("main.shiki"),
        "module main\nimport ir_corpus\nimport verify\n\nfn main() effects { Console } {\n  \
         for case in ir_corpus.cases() {\n    println(\"# \" + case.name)\n    \
         let text = case.core.join(\"\\n\") + \"\\n\"\n    for line in verify.describe(text) {\n      \
         println(line)\n    }\n  }\n}\n",
    )
    .unwrap();
    let actual = shiki_with_stdin(&["run", "main.shiki", "--target", target], dir.path(), None);
    let mut got = cases_of(&actual).into_iter();
    for (name, dump, report) in reference() {
        let (head, body) = got
            .next()
            .unwrap_or_else(|| panic!("{target}: {name}: no output"));
        assert_eq!(head, name, "{target}");
        let body = body.as_str();
        let want = describe(&dump, &report);
        if body != want {
            let first = want
                .lines()
                .zip(body.lines())
                .position(|(a, b)| a != b)
                .unwrap_or(want.lines().count().min(body.lines().count()));
            let around = |text: &str| {
                text.lines()
                    .skip(first.saturating_sub(2))
                    .take(5)
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            panic!(
                "{target}: {name}: line {} differs\n--- shiki_interpreter::ir\n{}\n--- compiler/\n{}",
                first + 1,
                around(&want),
                around(body)
            );
        }
    }
    assert!(got.next().is_none(), "{target}: extra output");
}

/// Every corpus program read, reprinted and verified by the Shiki port.
#[test]
fn shiki_matches_rust_dump_and_verify() {
    check_corpus("interpreter");
}

/// The same on the native, JavaScript and WASM targets (`--ignored`: it
/// needs rustc, Node and the wasm32-wasip1 target, like
/// `tests/backends.rs`).
#[test]
#[ignore]
fn targets_agree_with_the_rust_ir() {
    for target in ["native", "js", "wasm"] {
        check_corpus(target);
    }
}

/// ADR 0348. The interpreter unit test checks the generated corpus
/// against Rust. Exercise its other consumer in the CLI suite too.
#[test]
fn shared_liveness_contract() {
    shiki_with_stdin(&["test", "compiler/liveness_corpus.shiki"], &root(), None);
}

/// ADR 0351. Saved state of Native coroutines: live sets, field names and
/// logical bytes per suspension, and the SHK-B001 rejections.
#[test]
fn coroutine_saved_state() {
    shiki_with_stdin(
        &[
            "test",
            "compiler/async_corpus.shiki",
            "--filter",
            "coroutine_",
            "--timeout-ms",
            "120000",
        ],
        &root(),
        None,
    );
}

/// `shiki run compiler/main.shiki --stdin -- core` prints the reprint and
/// report of the dump on standard input; the `@test`s of the new modules
/// pass, including `ir_corpus.every_case_matches_rust`; the modules
/// typecheck.
#[test]
fn repository_driver_and_unit_tests() {
    let root = root();
    for module in ["main.shiki", "ir.shiki", "dump.shiki", "verify.shiki"] {
        shiki_with_stdin(&["check", &format!("compiler/{module}")], &root, None);
    }
    for module in ["ir.shiki", "dump.shiki", "verify.shiki", "ir_corpus.shiki"] {
        shiki_with_stdin(&["test", &format!("compiler/{module}")], &root, None);
    }
    for (name, dump, report) in reference() {
        if ![
            "golden",
            "ids_spans_and_open_types",
            "quoted_names_and_trap_text",
        ]
        .contains(&name)
        {
            continue;
        }
        let actual = shiki_with_stdin(
            &["run", "compiler/main.shiki", "--stdin", "--", "core"],
            &root,
            Some(&dump),
        );
        assert_eq!(actual, describe(&dump, &report), "{name}");
    }
    // A malformed dump is a reader error, not a verdict.
    let actual = shiki_with_stdin(
        &["run", "compiler/main.shiki", "--stdin", "--", "core"],
        &root,
        Some("shiki-core v1 sources 1\nfn f0 m0 \"f\" @0:0..1 -> Int\n"),
    );
    assert!(actual.starts_with("! line 2: "), "{actual}");
}

/// End-to-end round-trip: `shiki build --target core-ir` on a tail-recursive
/// countdown (`sum(400, 0)`) emits `tail_jump`, which `compiler/main.shiki
/// --stdin -- core` parses, reprints identically, and verifies `ok`.
#[test]
fn core_ir_build_tail_jump_round_trips_through_selfhost() {
    let root = root();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("sum.shiki");
    std::fs::write(
        &src,
        "fn sum(n: Int, acc: Int) -> Int {\n  \
         if n <= 0 { acc } else { sum(n - 1, acc + n) }\n\
         }\n\
         fn main() effects { Console } {\n  \
         println(sum(400, 0))\n\
         }\n",
    )
    .unwrap();
    let dump = shiki_with_stdin(
        &["build", src.to_str().unwrap(), "--target", "core-ir"],
        dir.path(),
        None,
    );
    assert!(dump.contains("\n    tail_jump b1("), "{dump}");
    assert!(!dump.contains("tail-jump"), "{dump}");
    let actual = shiki_with_stdin(
        &["run", "compiler/main.shiki", "--stdin", "--", "core"],
        &root,
        Some(&dump),
    );
    assert_eq!(actual, describe(&dump, &["ok".into()]));
}
