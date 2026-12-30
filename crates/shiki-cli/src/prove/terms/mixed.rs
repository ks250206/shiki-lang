//! Proof terms beyond the linear kernel (ADR 0095). Each selected function
//! climbs a ladder of evidence and keeps the strongest level reached:
//!
//! 1. `kernel` — the linear-integer certificate of ADR 0052;
//! 2. `lean-checked` — the exported Lean 4 statement, closed by a tactic
//!    and accepted by the Lean kernel during this run;
//! 3. `proof-tree-checked` — a Z3 proof tree, every inference re-checked
//!    by Shiki's independent checker (`tree`);
//! 4. `solver-trusted` — unsat from every available selected solver.
//!
//! `--trust checked` accepts levels 1–3, `--trust solver` also level 4. A
//! failure never falls back to a weaker level than the one requested, and a
//! level is only reported after its check succeeded in this process.
use super::{Certificate, MAX_CERTIFICATE_BYTES, Proof, check, export, lean, search, smt, tree};
use crate::prove::{selected, shown, vc};
use crate::{ProofOptions, Trust};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::Checked;
use shiki_syntax::{Function, Program};
use std::{
    collections::{BTreeMap, HashSet},
    fmt::Write as _,
    io::{Read, Write as _},
    path::PathBuf,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Level {
    Kernel,
    Lean,
    Tree,
    Solver,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Kernel => "kernel",
            Level::Lean => "lean-checked",
            Level::Tree => "proof-tree-checked",
            Level::Solver => "solver-trusted",
        }
    }
    fn status(self) -> &'static str {
        match self {
            Level::Kernel => "kernel_checked",
            Level::Lean => "lean_checked",
            Level::Tree => "proof_tree_checked",
            Level::Solver => "verified",
        }
    }
    fn parse(s: &str) -> Option<Self> {
        [Level::Kernel, Level::Lean, Level::Tree, Level::Solver]
            .into_iter()
            .find(|l| l.name() == s)
    }
    fn accepted(self, trust: Trust) -> bool {
        match trust {
            Trust::Kernel => self == Level::Kernel,
            Trust::Checked => self <= Level::Tree,
            Trust::Solver => true,
        }
    }
}

struct Item<'p> {
    f: &'p Function,
    proof: Proof,
    level: Option<Level>,
    precondition: Level,
    query: Option<vc::Query>,
    obligations: usize,
    /// Lean theorem names and their closure, when exported.
    lean: Vec<(String, Option<bool>)>,
    reasons: Vec<String>,
    supplied: Option<Level>,
    /// The certificate's record, on replay.
    given: Option<Proof>,
    /// Solvers whose answers this query trusts.
    trusted: Vec<&'static str>,
}

struct Solver {
    name: &'static str,
    version: Option<String>,
}

fn solver_version(name: &str) -> Option<String> {
    let flag = if name == "z3" {
        "-version"
    } else {
        "--version"
    };
    Command::new(name)
        .arg(flag)
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(|l| l.trim().to_owned()))
        .filter(|s| !s.is_empty())
}

/// Run a solver on a script, bounded by `limit`, reading at most `cap`
/// bytes of output. `None` is a timeout.
fn run_solver(name: &str, script: &str, limit: Duration, cap: usize) -> Option<String> {
    let mut input = tempfile::NamedTempFile::new().ok()?;
    input.write_all(script.as_bytes()).ok()?;
    let out = tempfile::NamedTempFile::new().ok()?;
    let mut cmd = Command::new(name);
    if name == "z3" {
        cmd.arg("-smt2")
            .arg(format!("-T:{}", limit.as_secs().max(1)));
    } else {
        cmd.arg("--lang")
            .arg("smt2")
            .arg(format!("--tlimit={}", limit.as_millis()));
    }
    let mut child = cmd
        .arg(input.path())
        .stdin(Stdio::null())
        .stdout(out.reopen().ok()?)
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let start = Instant::now();
    loop {
        if child.try_wait().ok()?.is_some() {
            break;
        }
        if start.elapsed() >= limit + Duration::from_millis(500) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut data = String::new();
    std::fs::File::open(out.path())
        .ok()?
        .take(cap as u64)
        .read_to_string(&mut data)
        .ok()?;
    Some(data)
}

/// A Lean executable, `SHIKI_LEAN` or else `lean` on `PATH`, with its
/// version line. Lean runs in the current directory, so an elan
/// `lean-toolchain` there selects the version that checks the export.
fn lean_command() -> Option<(PathBuf, String)> {
    let candidate = std::env::var_os("SHIKI_LEAN")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("lean"));
    let output = Command::new(&candidate)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let version = String::from_utf8(output.stdout).ok()?;
    Some((
        candidate,
        version.lines().next().unwrap_or("").trim().to_owned(),
    ))
}

/// Lean source for general queries: one namespace per query.
struct LeanFile {
    text: String,
    /// (query index, theorem name, first line, last line)
    spans: Vec<(usize, String, usize, usize)>,
}

fn core_header() -> String {
    include_str!("../../../../../formal/Shiki/Core.lean")
        .lines()
        .filter(|l| !l.starts_with("import "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// How each exported theorem is proved.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Proofs {
    /// The tactic pipeline only (for probing, or when known to close).
    Tactics,
    /// The pipeline with a final explicit `sorry` (Lean unavailable).
    Fallback,
}

fn theorem_text(out: &mut String, t: &export::Theorem, proof: Option<Proofs>) -> String {
    out.push_str("set_option linter.unusedVariables false in\n");
    writeln!(
        out,
        "theorem {} :{}",
        t.name,
        t.statement.trim_end_matches('\n')
    )
    .unwrap();
    out.push_str(" := by\n");
    let Some(mode) = proof else {
        out.push_str("  sorry\n");
        return String::new();
    };
    if !t.intros.is_empty() {
        writeln!(out, "  intro {}", t.intros.join(" ")).unwrap();
    }
    out.push_str("  first\n    | shiki_auto\n");
    if !t.hints.is_empty() {
        let hints = t.hints.join("; ");
        writeln!(out, "    | ({hints}; shiki_auto)").unwrap();
    }
    if mode == Proofs::Fallback {
        out.push_str("    | sorry\n");
    }
    String::new()
}

fn general_block(
    index: usize,
    file: usize,
    smt: &str,
    e: &export::Export,
    proofs: &[Option<Proofs>],
    file_out: &mut LeanFile,
) {
    let out = &mut file_out.text;
    writeln!(
        out,
        "\n-- Query {index} from file {file}, SMT-LIB sha256:{:x}\nnamespace Shiki.Q{index}\nopen Classical\n",
        Sha256::digest(smt.as_bytes())
    )
    .unwrap();
    out.push_str(&e.prelude);
    for (t, proof) in e.theorems.iter().zip(proofs) {
        let first = out.lines().count() + 1;
        theorem_text(out, t, *proof);
        let last = out.lines().count();
        file_out.spans.push((index, t.name.clone(), first, last));
    }
    writeln!(out, "\nend Shiki.Q{index}").unwrap();
}

/// Printed by the last command of every file Lean checks: output without
/// it means Lean stopped early, and nothing is classified.
const SENTINEL: &str = "SHIKI_LEAN_EOF";

/// Run Lean on `text` (the sentinel is appended). Answers the file name and
/// the output, or `None` when Lean did not exit normally (a signal, a
/// timeout or an unexpected exit code) or stopped before the sentinel.
fn run_lean(lean: &PathBuf, text: &str) -> Option<(String, String, bool)> {
    let dir = tempfile::tempdir().ok()?;
    let path = dir.path().join("Probe.lean");
    std::fs::write(&path, format!("{text}\n#eval IO.println \"{SENTINEL}\"\n")).ok()?;
    // Output goes to a file: a full pipe would block Lean.
    let log = dir.path().join("probe.log");
    let sink = std::fs::File::create(&log).ok()?;
    let mut child = Command::new(lean)
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(sink.try_clone().ok()?)
        .stderr(sink)
        .spawn()
        .ok()?;
    let start = Instant::now();
    let limit = Duration::from_secs(600);
    let status = loop {
        if let Some(s) = child.try_wait().ok()? {
            break s;
        }
        if start.elapsed() > limit {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    // 0: no errors; 1: errors were reported. Anything else is a crash.
    if !matches!(status.code(), Some(0 | 1)) {
        return None;
    }
    let mut output = String::new();
    std::fs::File::open(&log)
        .ok()?
        .take(64 << 20)
        .read_to_string(&mut output)
        .ok()?;
    if !output.lines().any(|l| l.trim_end() == SENTINEL) {
        return None;
    }
    // Messages Lean prints without a position: it failed as a whole.
    let global = output.lines().any(|l| {
        [
            "error",
            "INTERNAL PANIC",
            "PANIC",
            "uncaught exception",
            "Stack overflow",
        ]
        .iter()
        .any(|p| l.starts_with(p))
    });
    if global {
        return None;
    }
    Some((
        path.to_string_lossy().into_owned(),
        output,
        status.success(),
    ))
}

/// Typecheck once; the theorems without any error are the candidates.
fn probe(
    lean: &PathBuf,
    text: &str,
    spans: &[(usize, String, usize, usize)],
) -> Option<HashSet<String>> {
    let (name, output, _) = run_lean(lean, text)?;
    let mut failed = HashSet::new();
    for line in output.lines() {
        let Some(rest) = line.strip_prefix(&name).and_then(|r| r.strip_prefix(':')) else {
            continue;
        };
        let mut parts = rest.splitn(3, ':');
        let (Some(l), Some(_), Some(msg)) = (parts.next(), parts.next(), parts.next()) else {
            return None;
        };
        let Ok(l) = l.trim().parse::<usize>() else {
            return None;
        };
        if !(msg.trim_start().starts_with("error") || msg.contains("declaration uses 'sorry'")) {
            continue;
        }
        match spans.iter().find(|(_, _, a, b)| (*a..=*b).contains(&l)) {
            Some((_, n, _, _)) => {
                failed.insert(n.clone());
            }
            // An error outside every theorem: the header itself failed.
            None => return None,
        }
    }
    Some(
        spans
            .iter()
            .map(|s| s.1.clone())
            .filter(|n| !failed.contains(n))
            .collect(),
    )
}

/// The candidates alone must check without any error or `sorry`.
fn confirm(lean: &PathBuf, text: &str) -> bool {
    run_lean(lean, text).is_some_and(|(_, output, success)| {
        success
            && !output.contains("declaration uses 'sorry'")
            && !output.lines().any(|l| l.contains(": error"))
    })
}

pub fn run(
    p: &Program,
    checked: &Checked<'_>,
    json: bool,
    options: &ProofOptions,
    sources: &[(String, String)],
    ms: u32,
) -> bool {
    match verify(p, checked, options, sources, ms) {
        Ok((cert, report, text, lean)) => {
            if let Some(source) = lean {
                print!("{source}");
            } else if options.emit {
                let encoded = serde_json::to_string(&cert).unwrap();
                if encoded.len() + 1 > MAX_CERTIFICATE_BYTES {
                    eprintln!("SHK-K002 proof term certificate too large");
                    return false;
                }
                println!("{encoded}");
            } else if json {
                println!("{report}");
            } else {
                print!("{text}");
            }
            true
        }
        Err(reason) => {
            if json && !options.emit && !options.lean {
                println!(
                    "{}",
                    json!({"schemaVersion":1,"status":"unverified","code":"SHK-K002","solver":null,"reason":reason})
                );
            } else {
                eprintln!("SHK-K002 {reason}");
            }
            false
        }
    }
}

type Outcome = (Certificate, Value, String, Option<String>);

fn verify(
    p: &Program,
    checked: &Checked<'_>,
    options: &ProofOptions,
    sources: &[(String, String)],
    ms: u32,
) -> Result<Outcome, String> {
    if checked.proofs.iter().any(|t| !t.assumptions.is_empty()) {
        return Err("proof terms do not permit axioms".into());
    }
    let threshold = options.trust;
    let mut cert = Certificate {
        schema_version: 3,
        compiler: env!("CARGO_PKG_VERSION").into(),
        profile: if options.strict { "strict" } else { "verified" }.into(),
        trust: if threshold == Trust::Solver {
            "solver"
        } else {
            "checked"
        }
        .into(),
        sources: sources
            .iter()
            .map(|(_, s)| format!("sha256:{:x}", Sha256::digest(s.as_bytes())))
            .collect(),
        queries: vec![],
    };
    let mut supplied = options
        .replay
        .as_deref()
        .map(|path| cert.read(path).map(Vec::into_iter))
        .transpose()?;
    let solver_names: Vec<&'static str> = options
        .solvers
        .as_deref()
        .unwrap_or(&["z3".to_owned()])
        .iter()
        .map(|s| if s == "cvc5" { "cvc5" } else { "z3" })
        .collect();
    let solvers: Vec<Solver> = solver_names
        .iter()
        .map(|n| Solver {
            name: n,
            version: solver_version(n),
        })
        .collect();
    let z3 = solver_version("z3");
    let budget = Duration::from_millis(ms.into());
    let mut kernel_lean = options.lean.then(String::new);
    let mut items: Vec<Item<'_>> = vec![];
    let mut typed = vec![];
    for f in p
        .functions
        .iter()
        .filter(|f| !crate::prove::implicit(f))
        .chain(p.impls.iter().flat_map(|i| &i.methods))
    {
        if !selected(f, checked, options.strict) {
            typed.push(shown(&f.name.text));
            continue;
        }
        let context = |reason: &str| format!("in {}: {reason}", shown(&f.name.text));
        let given = supplied
            .as_mut()
            .map(|iter| iter.next().ok_or("missing proof term"))
            .transpose()?;
        let given_level = match &given {
            Some(g) => Some(
                g.trust
                    .as_deref()
                    .and_then(Level::parse)
                    .ok_or_else(|| context("unknown trust level in certificate"))?,
            ),
            None => None,
        };
        let index = items.len();
        // 1. The arithmetic kernel.
        if given_level.is_none_or(|l| l == Level::Kernel) {
            let kernel = vc::generate(f, p, checked, options.strict, true)
                .map_err(|e| e.reason)
                .and_then(|vc| {
                    let obligations = vc.obligations.len();
                    let given = given.clone().map(|mut g| {
                        g.trust = None;
                        g
                    });
                    let mut buffer = kernel_lean.as_ref().map(|_| String::new());
                    let proof = check(f, vc, given, index, &mut buffer)?;
                    Ok((proof, obligations, buffer))
                });
            match kernel {
                Ok((mut proof, obligations, buffer)) => {
                    if let (Some(all), Some(part)) = (kernel_lean.as_mut(), buffer) {
                        let ieee = include_str!("ieee.lean");
                        if all.contains("namespace Shiki.Binary64") {
                            all.push_str(&part.replacen(ieee, "", 1));
                        } else {
                            all.push_str(&part);
                        }
                    }
                    proof.trust = Some("kernel".into());
                    items.push(Item {
                        f,
                        proof,
                        level: Some(Level::Kernel),
                        precondition: Level::Kernel,
                        query: None,
                        obligations,
                        lean: vec![],
                        reasons: vec![],
                        supplied: given_level,
                        given: None,
                        trusted: vec![],
                    });
                    continue;
                }
                Err(reason) if given_level == Some(Level::Kernel) => return Err(context(reason)),
                Err(_) => {}
            }
        }
        // The full verification condition, as the solver path checks it.
        let q = vc::generate(f, p, checked, options.strict, false).map_err(|error| {
            let s = error.span;
            context(&format!(
                "{} at file {} bytes {}..{}",
                error.reason, s.file, s.start, s.end
            ))
        })?;
        if let Some(g) = &given
            && (g.name != f.name.text
                || g.file != f.name.span.file
                || g.smtlib != q.smt
                || g.preconditions != q.admissible
                || !g.ieee.is_empty()
                || !g.refutations.is_empty())
        {
            return Err(context("proof term query mismatch"));
        }
        let mut proof = Proof {
            name: f.name.text.clone(),
            file: f.name.span.file,
            smtlib: q.smt.clone(),
            ieee: vec![],
            preconditions: q.admissible.clone(),
            witness: None,
            refutations: vec![],
            trust: None,
            proof_tree: None,
            lean: None,
            solvers: None,
            precondition_trust: None,
        };
        // Strict mode: the preconditions must be satisfiable. A kernel
        // witness when they are linear, otherwise only a solver answer.
        let mut precondition = Level::Kernel;
        let mut pre_trusted = vec![];
        if let Some(pre) = &q.admissible {
            let point = given.as_ref().and_then(|g| g.witness.clone());
            let lowered = smt::lower(pre);
            let witnessed = match &lowered {
                Ok(lq) => {
                    let point = match point {
                        Some(pt) => Some(pt),
                        None => search::witness(&lq.branches, lq.vars).ok(),
                    };
                    point.filter(|pt| {
                        pt.len() == lq.vars
                            && lq
                                .branches
                                .iter()
                                .any(|b| super::linear::satisfies(b, pt).unwrap_or(false))
                    })
                }
                Err(_) => None,
            };
            match witnessed {
                Some(pt) => proof.witness = Some(pt),
                None => {
                    if given.as_ref().is_some_and(|g| g.witness.is_some()) {
                        return Err(context("invalid precondition witness"));
                    }
                    // Every installed selected solver must answer sat.
                    let installed: Vec<&Solver> =
                        solvers.iter().filter(|s| s.version.is_some()).collect();
                    let sat = !installed.is_empty()
                        && installed.iter().all(|s| {
                            run_solver(s.name, pre, budget, 1 << 16)
                                .is_some_and(|o| o.trim() == "sat")
                        });
                    if !sat {
                        return Err(context("could not establish a legal input"));
                    }
                    pre_trusted = installed.iter().map(|s| s.name).collect();
                    precondition = Level::Solver;
                    proof.precondition_trust = Some(Level::Solver.name().into());
                }
            }
        }
        items.push(Item {
            f,
            proof,
            level: None,
            precondition,
            obligations: q.obligations.len(),
            query: Some(q),
            lean: vec![],
            reasons: vec![],
            supplied: given_level,
            given,
            trusted: pre_trusted,
        });
    }
    if items.is_empty() {
        return Err("no SMT obligations selected".into());
    }
    if supplied.is_some_and(|mut iter| iter.next().is_some()) {
        return Err("trailing proof terms".into());
    }
    // 2. Lean: translate every remaining query, typecheck once.
    let lean = lean_command();
    let mut exports: BTreeMap<usize, Result<export::Export, &'static str>> = BTreeMap::new();
    for (i, item) in items.iter().enumerate() {
        if let Some(q) = &item.query {
            exports.insert(i, export::translate(&q.smt, i));
        }
    }
    // On replay, only queries claiming lean-checked need Lean (and the
    // export, when asked for, its closure).
    let wanted = options.lean
        || items
            .iter()
            .any(|i| i.query.is_some() && i.supplied.is_none_or(|l| l == Level::Lean));
    let mut closed: Option<HashSet<String>> = None;
    if let Some((lean, _)) = &lean
        && wanted
        && exports.values().any(Result::is_ok)
    {
        let mut file = LeanFile {
            text: format!("{}\n{}\n", lean::HEADER, core_header()),
            spans: vec![],
        };
        for (i, e) in &exports {
            if let Ok(e) = e {
                let item = &items[*i];
                let proofs = vec![Some(Proofs::Tactics); e.theorems.len()];
                general_block(
                    *i,
                    item.f.name.span.file,
                    &item.proof.smtlib,
                    e,
                    &proofs,
                    &mut file,
                );
            }
        }
        closed = probe(lean, &file.text, &file.spans);
        // A second run of the candidates alone: a crash or an abort in the
        // first run can never mark an unchecked theorem closed.
        if let Some(candidates) = &closed
            && !candidates.is_empty()
        {
            let mut again = LeanFile {
                text: format!("{}\n{}\n", lean::HEADER, core_header()),
                spans: vec![],
            };
            for (i, e) in &exports {
                if let Ok(e) = e {
                    let mut kept = e.clone();
                    kept.theorems.retain(|t| candidates.contains(&t.name));
                    if kept.theorems.is_empty() {
                        continue;
                    }
                    let item = &items[*i];
                    let proofs = vec![Some(Proofs::Tactics); kept.theorems.len()];
                    general_block(
                        *i,
                        item.f.name.span.file,
                        &item.proof.smtlib,
                        &kept,
                        &proofs,
                        &mut again,
                    );
                }
            }
            if !confirm(lean, &again.text) {
                closed = None;
            }
        }
    }
    for (i, item) in items.iter_mut().enumerate() {
        let Some(Ok(e)) = exports.get(&i) else {
            if item.query.is_some() {
                item.reasons.push("Lean: outside the translation".into());
            }
            continue;
        };
        item.lean = e
            .theorems
            .iter()
            .map(|t| (t.name.clone(), closed.as_ref().map(|c| c.contains(&t.name))))
            .collect();
        // Lean closure never replaces the level a certificate claims.
        if item.supplied.is_some_and(|l| l != Level::Lean) {
            continue;
        }
        if item.lean.iter().all(|(_, c)| *c == Some(true)) {
            let digest = Sha256::digest(
                e.theorems
                    .iter()
                    .map(|t| t.statement.as_str())
                    .collect::<String>()
                    .as_bytes(),
            );
            item.proof.lean = Some(format!("sha256:{digest:x}"));
            item.level = Some(Level::Lean);
        } else if lean.is_none() {
            item.reasons.push("Lean: unavailable".into());
        } else if closed.is_none() {
            item.reasons.push("Lean: the check did not complete".into());
        } else {
            item.reasons
                .push("Lean: tactics left obligations open".into());
        }
    }
    // 3. Proof trees, produced by Z3 and checked independently.
    for item in items.iter_mut() {
        let (Some(q), None) = (&item.query, item.level) else {
            continue;
        };
        if item.supplied == Some(Level::Lean) {
            return Err(format!(
                "in {}: lean-checked evidence could not be re-established",
                shown(&item.f.name.text)
            ));
        }
        let text = match item.supplied {
            // Replay: the certificate carries the tree; Z3 is not run.
            Some(Level::Tree) => match item.given.as_ref().and_then(|g| g.proof_tree.clone()) {
                Some(t) => t,
                None => {
                    return Err(format!(
                        "in {}: missing proof tree",
                        shown(&item.f.name.text)
                    ));
                }
            },
            Some(_) => continue,
            None if z3.is_some() => {
                let script = format!("(set-option :produce-proofs true)\n{}(get-proof)\n", q.smt);
                match run_solver("z3", &script, budget, tree::MAX_PROOF_BYTES + 64).and_then(|o| {
                    o.strip_prefix("unsat\r\n")
                        .or_else(|| o.strip_prefix("unsat\n"))
                        .map(str::to_owned)
                }) {
                    Some(t) => t,
                    None => {
                        item.reasons.push("proof tree: Z3 gave no proof".into());
                        continue;
                    }
                }
            }
            None => {
                item.reasons.push("proof tree: z3 not found on PATH".into());
                continue;
            }
        };
        match tree::check(&q.smt, &text) {
            Ok(_) => {
                item.level = Some(Level::Tree);
                item.proof.proof_tree = Some(text);
            }
            Err(e) => {
                if item.supplied == Some(Level::Tree) {
                    return Err(format!(
                        "in {}: invalid proof tree: {e}",
                        shown(&item.f.name.text)
                    ));
                }
                item.reasons.push(format!("proof tree: {e}"));
            }
        }
    }
    // 4. Solver answers, only where the requested trust admits them. A
    // query whose precondition only a solver established is solver-trusted
    // whatever proves its goal, so its goal is recorded the way a replay of
    // a solver-trusted entry re-establishes it: by solver answers, without
    // a proof tree or Lean digest.
    for item in items.iter_mut() {
        let downgraded = item.precondition == Level::Solver
            && matches!(item.level, Some(Level::Lean | Level::Tree));
        let (Some(q), true) = (&item.query, item.level.is_none() || downgraded) else {
            continue;
        };
        if threshold != Trust::Solver {
            continue;
        }
        if downgraded {
            item.level = None;
            item.proof.lean = None;
            item.proof.proof_tree = None;
        }
        let mut agreed = vec![];
        let mut names = vec![];
        let mut refused = false;
        for s in &solvers {
            let Some(version) = &s.version else {
                item.reasons
                    .push(format!("solver {}", crate::prove::solver_hint(s.name)));
                continue;
            };
            let proven = if s.name == "z3" {
                crate::prove::verify(q, ms).is_ok_and(|r| r["status"] == "proven")
            } else {
                run_solver(s.name, &q.smt, budget, 1 << 16).is_some_and(|o| o.trim() == "unsat")
            };
            if proven {
                agreed.push(version.clone());
                names.push(s.name);
            } else {
                refused = true;
                item.reasons.push(format!("solver {}: not proven", s.name));
            }
        }
        if !agreed.is_empty() && !refused {
            item.level = Some(Level::Solver);
            item.proof.solvers = Some(agreed);
            for n in names {
                if !item.trusted.contains(&n) {
                    item.trusted.push(n);
                }
            }
        }
    }
    // Final levels and the threshold.
    for item in &mut items {
        let Some(level) = item.level else {
            return Err(format!(
                "in {}: not established at trust level {} ({})",
                shown(&item.f.name.text),
                cert.trust,
                item.reasons.join("; ")
            ));
        };
        let level = level.max(item.precondition);
        if !level.accepted(threshold) {
            return Err(format!(
                "in {}: only {} evidence, below trust level {}",
                shown(&item.f.name.text),
                level.name(),
                cert.trust
            ));
        }
        if let Some(s) = item.supplied
            && s != level
        {
            return Err(format!(
                "in {}: certificate claims {}, established {}",
                shown(&item.f.name.text),
                s.name(),
                level.name()
            ));
        }
        item.level = Some(level);
        item.proof.trust = Some(level.name().into());
        // Replay: the re-established record must be the certificate's,
        // field by field (proof tree, Lean digest, solver versions,
        // precondition trust and witness); extra evidence is rejected.
        if let Some(g) = &item.given
            && *g != item.proof
        {
            return Err(format!(
                "in {}: certificate evidence does not match the {} check",
                shown(&item.f.name.text),
                level.name()
            ));
        }
    }
    // Lean output in query order.
    let lean_text = options.lean.then(|| {
        let mut file = LeanFile {
            text: lean::HEADER.to_owned(),
            spans: vec![],
        };
        for (i, digest) in cert.sources.iter().enumerate() {
            writeln!(file.text, "-- Source {i} {digest}").unwrap();
        }
        match &lean {
            Some((_, v)) => writeln!(file.text, "-- Tactic closure checked by {v}").unwrap(),
            None => file
                .text
                .push_str("-- Lean unavailable: tactic closure unchecked\n"),
        }
        if exports.values().any(Result::is_ok) {
            file.text.push('\n');
            file.text.push_str(&core_header());
            file.text.push('\n');
        }
        // Kernel blocks were produced in order; interleave by index.
        let kernel = kernel_lean.clone().unwrap_or_default();
        let mut blocks: Vec<(usize, String)> = split_queries(&kernel);
        for (i, item) in items.iter().enumerate() {
            if item.level == Some(Level::Kernel) {
                continue;
            }
            let mut part = LeanFile {
                text: String::new(),
                spans: vec![],
            };
            match exports.get(&i) {
                Some(Ok(e)) => {
                    let proofs: Vec<Option<Proofs>> = item
                        .lean
                        .iter()
                        .map(|(_, c)| match c {
                            Some(true) => Some(Proofs::Tactics),
                            Some(false) => None,
                            None => Some(Proofs::Fallback),
                        })
                        .collect();
                    general_block(
                        i,
                        item.f.name.span.file,
                        &item.proof.smtlib,
                        e,
                        &proofs,
                        &mut part,
                    );
                }
                _ => {
                    writeln!(
                        part.text,
                        "\n-- Query {i} from file {}: not exported (outside the Lean translation)",
                        item.f.name.span.file
                    )
                    .unwrap();
                }
            }
            blocks.push((i, part.text));
        }
        blocks.sort_by_key(|b| b.0);
        for (_, b) in blocks {
            file.text.push_str(&b);
        }
        file.text.push_str(&summary(&items));
        file.text
    });
    // Report.
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    let mut rows = vec![];
    let mut text = String::new();
    for item in &items {
        let level = item.level.unwrap();
        *counts.entry(level.name()).or_default() += 1;
        let mut row = json!({"function":shown(&item.f.name.text),"status":level.status(),"trust":level.name(),
            "obligations":item.obligations});
        if level == Level::Kernel {
            row["branches"] = json!(item.proof.refutations.len());
        }
        if !item.lean.is_empty() {
            let closed = item.lean.iter().filter(|(_, c)| *c == Some(true)).count();
            let open = item.lean.iter().filter(|(_, c)| *c == Some(false)).count();
            row["lean"] = json!({"theorems":item.lean.len(),"closed":closed,"sorry":open,
                "unchecked":item.lean.len() - closed - open});
        }
        if item.precondition != Level::Kernel {
            row["preconditions"] = json!(item.precondition.name());
        }
        if let Some(s) = &item.proof.solvers {
            row["solvers"] = json!(s);
        }
        writeln!(text, "{}: {}", shown(&item.f.name.text), level.status()).unwrap();
        rows.push(row);
    }
    for name in &typed {
        rows.push(json!({"function":name,"status":"typed"}));
        writeln!(text, "{name}: typed").unwrap();
    }
    let weakest = items.iter().map(|i| i.level.unwrap()).max().unwrap();
    let all_kernel = weakest == Level::Kernel;
    // Every solver whose answer a solver-trusted query relies on, for its
    // goal or its preconditions.
    let trusted: Vec<String> = solvers
        .iter()
        .filter(|s| {
            items
                .iter()
                .any(|i| i.level == Some(Level::Solver) && i.trusted.contains(&s.name))
        })
        .map(|s| s.name.to_owned())
        .collect();
    let report = json!({"schemaVersion":1,"status":weakest.status(),"profile":cert.profile,
        "scope":if options.strict {"all loaded functions and logical declarations"} else {"logical declarations and annotated functions"},
        "trust":weakest.name(),"requestedTrust":cert.trust,
        "proofSystem":if all_kernel {"linear-integer"} else {"mixed"},
        "solver":if trusted.is_empty() { Value::Null } else { json!(trusted.join("+")) },
        "solvers":solvers.iter().map(|s| json!({"name":s.name,"version":s.version})).collect::<Vec<_>>(),
        "lean":lean.as_ref().map(|(_, v)| v),
        "trustLevels":counts,
        "certificateReplayed":options.replay.is_some(),"functions":rows,
        "theorems":crate::logic::report(&checked.proofs)});
    let parts: Vec<String> = counts.iter().map(|(k, v)| format!("{v} {k}")).collect();
    writeln!(text, "{} ({})", weakest.status(), parts.join(", ")).unwrap();
    cert.queries = items.into_iter().map(|i| i.proof).collect();
    Ok((cert, report, text, lean_text))
}

/// Split kernel Lean output into per-query blocks by their header comment.
fn split_queries(text: &str) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = vec![];
    let mut current: Option<(usize, String)> = None;
    let mut preamble = String::new();
    for line in text.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("-- Query ")
            && let Some(n) = rest.split(' ').next().and_then(|n| n.parse::<usize>().ok())
        {
            if let Some(c) = current.take() {
                out.push(c);
            }
            // The blank line before the header belongs to this block.
            let lead = if preamble.ends_with('\n') { "\n" } else { "" };
            current = Some((n, format!("{lead}{line}")));
            preamble.clear();
            continue;
        }
        match &mut current {
            Some((_, b)) => b.push_str(line),
            None => preamble.push_str(line),
        }
    }
    if let Some(c) = current {
        out.push(c);
    }
    if let Some(first) = out.first_mut()
        && !preamble.trim().is_empty()
    {
        first.1.insert_str(0, &preamble);
    }
    out
}

fn summary(items: &[Item<'_>]) -> String {
    let mut closed = 0;
    let mut open = 0;
    let mut unchecked = 0;
    let mut out = String::from("\n/- Shiki obligation summary (ADR 0095)\n");
    for (i, item) in items.iter().enumerate() {
        let level = item.level.map_or("none", Level::name);
        if item.level == Some(Level::Kernel) {
            writeln!(out, "   query {i}: kernel certificate, closed").unwrap();
            closed += 1;
            continue;
        }
        if item.lean.is_empty() {
            writeln!(out, "   query {i}: {level}, not exported").unwrap();
            continue;
        }
        for (name, c) in &item.lean {
            let state = match c {
                Some(true) => {
                    closed += 1;
                    "closed by tactics"
                }
                Some(false) => {
                    open += 1;
                    "sorry"
                }
                None => {
                    unchecked += 1;
                    "unchecked (Lean unavailable at export; falls back to sorry)"
                }
            };
            writeln!(out, "   query {i} {name}: {level}, {state}").unwrap();
        }
    }
    writeln!(
        out,
        "   closed: {closed}, sorry: {open}, unchecked: {unchecked}\n-/"
    )
    .unwrap();
    out
}
