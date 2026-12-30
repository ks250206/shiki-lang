//! SMT is an explicit external trust boundary. Never treat an unavailable,
//! timed-out or unsupported query as a proof.
mod counterexample;
mod terms;
mod vc;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_syntax::{Expr, ExprKind, Program, Statement};
use std::{
    fs,
    io::{self, Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn annotated(e: &Expr) -> bool {
    e.any(&mut |e| match &e.kind {
        ExprKind::Block(stmts, _) => stmts.iter().any(|s| matches!(s, Statement::Assert(_))),
        ExprKind::While(_, s, _) | ExprKind::For(_, _, s, _) => {
            !s.invariants.is_empty() || s.decreases.is_some()
        }
        _ => false,
    })
}

fn solve(script: &str, start: Instant, limit: Duration) -> io::Result<Option<String>> {
    solve_until(script, start, limit, &|| false)
}
/// `solve`, abandoned (as a timeout) as soon as `stop` holds.
fn solve_until(
    script: &str,
    start: Instant,
    limit: Duration,
    stop: &dyn Fn() -> bool,
) -> io::Result<Option<String>> {
    if start.elapsed() >= limit || stop() {
        return Ok(None);
    }
    let mut input = tempfile::NamedTempFile::new()?;
    writeln!(
        input,
        "(set-option :timeout {})\n{}",
        limit.as_millis(),
        script
    )?;
    let out = tempfile::NamedTempFile::new()?;
    let mut child = Command::new("z3")
        .arg("-smt2")
        .arg(input.path())
        .stdin(Stdio::null())
        .stdout(out.reopen()?)
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| missing_solver("z3", e))?;
    loop {
        if let Some(status) = child.try_wait()? {
            if start.elapsed() >= limit {
                return Ok(None);
            }
            let mut data = String::new();
            fs::File::open(out.path())?
                .take(1024 * 1024)
                .read_to_string(&mut data)?;
            if !status.success() || data.contains("(error ") {
                return Err(io::Error::other(format!("Z3 error: {data}")));
            }
            return Ok(Some(data));
        }
        if start.elapsed() >= limit || stop() {
            let _ = child.kill();
            child.wait()?;
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}
/// How to get a solver that is not on PATH.
pub(crate) fn solver_hint(name: &str) -> String {
    match name {
        "cvc5" => "cvc5 not found on PATH; install cvc5 (e.g. apt install cvc5) or pass --solver z3".into(),
        _ => "z3 not found on PATH; install Z3 (e.g. apt install z3) or pass --solver cvc5 with --proof-terms --trust solver".into(),
    }
}

fn missing_solver(name: &str, e: io::Error) -> io::Error {
    if e.kind() == io::ErrorKind::NotFound {
        io::Error::new(io::ErrorKind::NotFound, solver_hint(name))
    } else {
        e
    }
}

/// The reason of an `unknown` verdict when the solver could not run.
fn solver_failure(e: &io::Error) -> String {
    if e.kind() == io::ErrorKind::NotFound {
        e.to_string()
    } else {
        format!("Z3: {e}")
    }
}

fn unsupported(error: vc::Unsupported) -> Value {
    let span = error.span;
    json!({"status":"unknown","reason":error.reason,
        "span":{"file":span.file,"startByte":span.start,"endByte":span.end}})
}

/// S-expressions of a `get-value` response, rendered canonically so that
/// a term matches whatever spacing and line breaks Z3 prints.
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

impl Sexp {
    fn parse(text: &str) -> Vec<Sexp> {
        let mut stack = vec![vec![]];
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '(' => stack.push(vec![]),
                ')' if stack.len() > 1 => {
                    let list = stack.pop().unwrap();
                    stack.last_mut().unwrap().push(Sexp::List(list));
                }
                c if c.is_whitespace() || c == ')' => {}
                '"' | '|' => {
                    // A quoted string or symbol. Inside a string literal a
                    // doubled `""` is one quote character (SMT-LIB 2.6).
                    let mut atom = String::from(c);
                    while let Some(next) = chars.next() {
                        atom.push(next);
                        if next == c {
                            if c == '"' && chars.peek() == Some(&'"') {
                                atom.push('"');
                                chars.next();
                                continue;
                            }
                            break;
                        }
                    }
                    stack.last_mut().unwrap().push(Sexp::Atom(atom));
                }
                c => {
                    let mut atom = String::from(c);
                    while let Some(&next) = chars.peek() {
                        if next.is_whitespace() || next == '(' || next == ')' {
                            break;
                        }
                        atom.push(next);
                        chars.next();
                    }
                    stack.last_mut().unwrap().push(Sexp::Atom(atom));
                }
            }
        }
        stack.swap_remove(0)
    }

    fn render(&self) -> String {
        match self {
            Sexp::Atom(atom) => atom.clone(),
            Sexp::List(items) => {
                let items = items.iter().map(Sexp::render).collect::<Vec<_>>();
                format!("({})", items.join(" "))
            }
        }
    }
}

/// The value of `term` in a `get-value` response, if Z3 reported one.
fn model_value(response: &str, term: &str) -> Option<String> {
    let wanted = Sexp::parse(term).first()?.render();
    let Some(Sexp::List(pairs)) = Sexp::parse(response).into_iter().next() else {
        return None;
    };
    pairs.iter().find_map(|pair| match pair {
        Sexp::List(items) if items.len() == 2 && items[0].render() == wanted => {
            Some(items[1].render())
        }
        _ => None,
    })
}

fn verify(q: &vc::Query, ms: u32) -> io::Result<Value> {
    let timeout = || {
        if q.smt.contains("(_ FloatingPoint 11 53)") || q.smt.contains("(_ to_fp 11 53)") {
            json!({"status":"timeout","reason": format!("IEEE 754 verification exceeded {ms} ms. Increase --timeout-ms (for example --timeout-ms {}).",ms.saturating_mul(4).max(1000))})
        } else if q.nonlinear {
            json!({"status":"timeout","reason": nonlinear_hint(&format!("exceeded {ms} ms"), ms)})
        } else if q.smt.contains("(str.len ") {
            // A string may have up to Int.MAX characters: a violation that
            // needs a longer one than Z3 can build never settles (ADR 0092).
            json!({"status":"timeout","reason": format!("string verification exceeded {ms} ms. A violation may need a very long string: bound the lengths (for example requires s.len() <= 1000) or increase --timeout-ms (for example --timeout-ms {}).", ms.saturating_mul(4).max(1000))})
        } else {
            json!({"status":"timeout"})
        }
    };
    let unknown = || {
        if q.nonlinear {
            json!({"status":"unknown","reason": nonlinear_hint("returned unknown", ms)})
        } else {
            json!({"status":"unknown","reason":"solver returned unknown"})
        }
    };
    let start = Instant::now();
    let run = |s: &str| solve(s, start, Duration::from_millis(ms.into()));
    if let Some(pre) = &q.admissible {
        match run(pre)?.as_deref().map(str::trim) {
            // A model may hold maps, sets or guarded values that no input
            // has: only a real finite input is a legal one (ADR 0092).
            Some("sat") if q.admissible_relaxed => {
                return Ok(
                    json!({"status":"unknown","reason":"could not establish a legal input: an input holds nested maps, sets or invariants the verifier cannot state"}),
                );
            }
            Some("sat") => {
                if let Some(concrete) = &q.admissible_concrete {
                    match run(concrete)?.as_deref().map(str::trim) {
                        Some("sat") => (),
                        None => return Ok(timeout()),
                        _ => {
                            return Ok(
                                json!({"status":"unknown","reason":"could not establish a legal input with small maps and sets"}),
                            );
                        }
                    }
                }
            }
            Some("unsat") => {
                return Ok(
                    json!({"status":"inconsistent","reason":"no input satisfies the preconditions"}),
                );
            }
            None => return Ok(timeout()),
            _ => {
                return Ok(
                    json!({"status":"unknown","reason":"could not establish a legal input"}),
                );
            }
        }
    }
    // Never use a relaxed model as a counterexample or as a witness that
    // preconditions are satisfiable. Leave most of the deadline for Z3.
    let budget = Duration::from_millis(ms.into());
    if let Some(query) = q.interval_query()
        && let Some(left) = budget.checked_sub(start.elapsed())
        && left >= Duration::from_millis(50)
        && solve(
            &query,
            start,
            budget - left + (left / 4).min(Duration::from_millis(500)),
        )?
        .as_deref()
        .map(str::trim)
            == Some("unsat")
    {
        return Ok(json!({"status":"proven","method":"ieee754-interval"}));
    }
    // For queries with defined ghost functions called at top level, try a
    // one-step QF unfolding pass first (uninterpreted declarations + one-step
    // definitional equations at each ground call site, no postcondition
    // axioms). This is sound for UNSAT and avoids Z3 4.8.x recfun divergence
    // on recursive definitions with conditional branches over recursive calls.
    if let Some(query) = q.unfolded_query()
        && let Some(left) = budget.checked_sub(start.elapsed())
        && left >= Duration::from_millis(50)
        && solve(
            &query,
            start,
            budget - left + (left / 4).min(Duration::from_millis(500)),
        )?
        .as_deref()
        .map(str::trim)
            == Some("unsat")
    {
        return Ok(json!({"status":"proven"}));
    }
    // Without the postcondition axioms over datatypes, Z3 settles most
    // refutable induction queries at once (ADR 0089). UNSAT stays a proof.
    if let Some(query) = q.refutation_query()
        && let Some(left) = budget.checked_sub(start.elapsed())
        && left >= Duration::from_millis(50)
    {
        let limit = budget - left + (left / 4).min(Duration::from_millis(1000));
        match solve(&query, start, limit)?.as_deref().map(str::trim) {
            Some("unsat") => return Ok(json!({"status":"proven"})),
            Some("sat") => return disprove(q, &query, &run, &timeout),
            _ => {}
        }
    }
    // A multiset query whose disjunction stalls gets a quarter of what is
    // left before its obligations are checked one at a time (ADR 0083).
    let split = q.split_queries();
    let output = if split.is_empty() {
        run(&q.smt)?
    } else {
        let left = budget.saturating_sub(start.elapsed());
        solve(&q.smt, start, budget - left + left / 4)?
    };
    let output = match output {
        Some(out) if matches!(out.trim(), "sat" | "unsat") => out,
        _ if !split.is_empty() => {
            return match split_solve(&split, start, budget)? {
                Split::Proven => Ok(json!({"status":"proven"})),
                Split::Sat(i) => disprove(q, &split[i], &run, &timeout),
                Split::Timeout => Ok(timeout()),
                Split::Unknown => Ok(unknown()),
            };
        }
        Some(out) => out,
        None => return Ok(timeout()),
    };
    match output.trim() {
        "unsat" => Ok(json!({"status":"proven"})),
        "sat" => disprove(q, &q.smt, &run, &timeout),
        "unknown" => Ok(unknown()),
        _ => Ok(json!({"status":"unknown","reason":"invalid solver response"})),
    }
}

/// Guidance when Z3 does not settle nonlinear integer arithmetic (a product
/// of two unknowns, or a quotient or remainder by an unknown). Nonlinear
/// integer arithmetic is undecidable, so no solver option makes every such
/// query terminate; the time limit or a smaller step is what helps.
fn nonlinear_hint(outcome: &str, ms: u32) -> String {
    format!(
        "nonlinear integer arithmetic (x * y, x / y or x % y with unknown y): Z3 {outcome}. \
         Increase --timeout-ms (for example --timeout-ms {}), or state an intermediate fact \
         with assert (such as a bound on a product) or a ghost fn lemma with ensures, so \
         each query needs a smaller nonlinear step.",
        ms.saturating_mul(4).max(1000)
    )
}

/// The outcome of checking each obligation of a split query on its own.
enum Split {
    Proven,
    /// The first obligation with a model.
    Sat(usize),
    Timeout,
    Unknown,
}

/// Check one query per obligation on a few Z3 processes. Every UNSAT proves
/// the disjunction; any SAT is a genuine model of it (ADR 0083). The first
/// model found stops the other solvers: one obligation that never settles
/// must not use up the time left to read the counterexample.
fn split_solve(scripts: &[String], start: Instant, budget: Duration) -> io::Result<Split> {
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    let next = AtomicUsize::new(0);
    let first = AtomicUsize::new(usize::MAX);
    let outcome = Mutex::new((false, false, None::<io::Error>));
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .clamp(1, 4)
        .min(scripts.len());
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    let found = || first.load(Ordering::SeqCst) != usize::MAX;
                    if i >= scripts.len() || found() {
                        break;
                    }
                    let answer = solve_until(&scripts[i], start, budget, &found);
                    let mut state = outcome.lock().unwrap_or_else(|e| e.into_inner());
                    match answer.as_ref().map(|a| a.as_deref().map(str::trim)) {
                        Ok(Some("unsat")) => {}
                        Ok(Some("sat")) => {
                            first.fetch_min(i, Ordering::SeqCst);
                        }
                        Ok(None) => state.0 = true,
                        Ok(Some(_)) => state.1 = true,
                        Err(_) => {
                            if let Err(e) = answer {
                                state.2.get_or_insert(e);
                            }
                        }
                    }
                }
            });
        }
    });
    let (timed_out, unknown, error) = outcome.into_inner().unwrap_or_else(|e| e.into_inner());
    let first = first.into_inner();
    if first != usize::MAX {
        return Ok(Split::Sat(first));
    }
    if let Some(e) = error {
        return Err(e);
    }
    Ok(if timed_out {
        Split::Timeout
    } else if unknown {
        Split::Unknown
    } else {
        Split::Proven
    })
}

const RELAXED_TABLES: &str = "the solver found a violation, but it involves a value that may be no real one (a map, set or value with an invariant inside another input, a ghost fn parameter, an induction hypothesis or an invariant the verifier cannot assume, or a loop or call result in code that never runs); no counterexample is reported";
const SMALL_TABLES: &str = "the solver found a violation, but none with input maps and sets of at most 8 entries whose length is their number of keys, and with every Int operand of a bitwise operator in a contract within 64 bits; no counterexample is reported";

/// Read a counterexample from a satisfiable `script`: the input values,
/// every violated obligation and the ghost calls in one model.
fn disprove(
    q: &vc::Query,
    script: &str,
    run: &dyn Fn(&str) -> io::Result<Option<String>>,
    timeout: &dyn Fn() -> Value,
) -> io::Result<Value> {
    // A table known only by its contract may have a length that no real
    // map has: read the model with real finite input tables (ADR 0092).
    if q.relaxed {
        return Ok(json!({"status":"unknown","reason":RELAXED_TABLES}));
    }
    let concrete = q.concrete(script);
    if let Some(concrete) = &concrete {
        match run(concrete)?.as_deref().map(str::trim) {
            Some("sat") => {}
            None => return Ok(timeout()),
            Some(_) => return Ok(json!({"status":"unknown","reason":SMALL_TABLES})),
        }
    }
    let script = concrete.as_deref().unwrap_or(script);
    let names = q
        .inputs
        .iter()
        .filter_map(|i| i.split_once('=').map(|(_, v)| v.to_string()))
        .chain((0..q.obligations.len()).map(|i| format!("bad{i}")))
        .chain(q.calls.iter().map(|(_, _, term)| term.clone()))
        .chain(counterexample::terms(q))
        .collect::<Vec<_>>()
        .join(" ");
    let Some(values) = run(&format!("{script}(get-value ({names}))\n"))? else {
        return Ok(timeout());
    };
    if !values.starts_with("sat\n") {
        let reason = if concrete.is_some() {
            SMALL_TABLES
        } else {
            "no model"
        };
        return Ok(json!({"status":"unknown","reason":reason}));
    }
    let failures = q
        .obligations
        .iter()
        .enumerate()
        .filter(|(i, _)| values.contains(&format!("(bad{i} true)")))
        .map(|(_, (kind, span))| json!({"kind":kind,"file":span.file,"startByte":span.start}))
        .collect::<Vec<_>>();
    let model = values[4..].trim();
    let mut counterexample = json!({"parameters":q.inputs,"constructors":q.constructors,
        "model":model,"values":counterexample::values(q, model)});
    if !q.calls.is_empty() {
        // Ghost calls with their values in this model (ADR 0074).
        counterexample["calls"] = q
            .calls
            .iter()
            .map(|(name, span, term)| {
                json!({"function":shown(name),"file":span.file,"startByte":span.start,
                            "term":term,"value":model_value(model, term)})
            })
            .collect();
    }
    Ok(json!({"status":"disproven","violations":failures,"counterexample":counterexample}))
}
// A recursive summary is an induction hypothesis. Check each dependency
// with *fresh* parameters, even for an editor query about only one member.
// Their individual queries are also selected for certificate replay and
// --proof-terms because all recursive functions must declare decreases.
fn verify_group(
    root: &shiki_syntax::Function,
    q: &vc::Query,
    p: &Program,
    checked: &shiki_interpreter::Checked<'_>,
    strict: bool,
    ms: u32,
) -> io::Result<Value> {
    let start = Instant::now();
    let result = verify(q, ms)?;
    if result["status"] != "proven" || q.dependencies.is_empty() {
        return Ok(result);
    }
    let mut visited = std::collections::BTreeSet::new();
    if p.functions.iter().any(|f| std::ptr::eq(f, root)) {
        visited.insert(root.name.text.clone());
    }
    let mut pending = q.dependencies.clone();
    while let Some(name) = pending.pop_first() {
        if !visited.insert(name.clone()) {
            continue;
        }
        let f = p
            .functions
            .iter()
            .find(|f| f.name.text == name)
            .expect("resolved recursive call");
        let dependency = match vc::generate(f, p, checked, strict, false) {
            Ok(q) => q,
            Err(reason) => {
                let mut report = unsupported(reason);
                report["dependency"] = json!(shown(&name));
                return Ok(report);
            }
        };
        let left = Duration::from_millis(ms.into()).saturating_sub(start.elapsed());
        let report = verify(&dependency, left.as_millis() as u32)?;
        if report["status"] != "proven" {
            return Ok(
                json!({"status":"unknown","dependency":shown(&name),"reason":"recursive contract was not established","cause":report}),
            );
        }
        pending.extend(dependency.dependencies);
    }
    Ok(result)
}

/// When a proof fails, name each callee whose result the prover could only
/// describe by a contract that does not exist (ADR 0094). The hint adds a
/// field; the status and every other field are unchanged.
fn hint(report: &mut Value, q: &vc::Query) {
    if report["status"] == "proven"
        || report.get("dependency").is_some()
        || q.uncontracted.is_empty()
    {
        return;
    }
    report["hints"] = q
        .uncontracted
        .iter()
        .map(|(name, site)| {
            let name = shown(name);
            let message = format!(
                "'{name}' has no ensures clause, so nothing is known about its result here: \
                 a recursive or early-return callee is used only through its contract. \
                 Add `ensures` to '{name}', or prove the fact you need with a lemma fn and call it"
            );
            json!({"kind":"callee without contract","function":name,
                "file":site.file,"startByte":site.start,"message":message})
        })
        .collect();
}

/// On-demand editor query. Callers supply an already checked document.
pub fn function(
    f: &shiki_syntax::Function,
    p: &Program,
    checked: &shiki_interpreter::Checked<'_>,
    ms: u32,
) -> Value {
    match vc::generate(f, p, checked, false, false) {
        Ok(q) => {
            let mut result = verify_group(f, &q, p, checked, false, ms)
                .unwrap_or_else(|e| json!({"status":"unknown","reason":solver_failure(&e)}));
            hint(&mut result, &q);
            result["obligations"] = json!(q.obligations.len());
            result
        }
        Err(error) => unsupported(error),
    }
}

/// A function's name as the program writes it. Linking qualifies names
/// (`@::main`, `geo::half`) and the functions the compiler generates for a
/// type carry its name before an `@` (`Percent@try_from`). Neither spelling
/// is source text, so a report never shows it. Certificates keep the linked
/// name, which identifies the function.
fn shown(name: &str) -> String {
    shiki_interpreter::display_name(name).replace('@', ".")
}

// Generated names include the defining file and parameter byte offset.
// The normalizer adds underscores when its prefix occurs in user code.
fn argument_helper(qualified: &str) -> bool {
    let name = qualified.rsplit("::").next().unwrap_or(qualified);
    let Some(suffix) = name.strip_prefix("__shikiArg") else {
        return false;
    };
    let Some(id) = suffix.trim_start_matches('_').strip_prefix("defaultArg") else {
        return false;
    };
    id.split_once('_').is_some_and(|(file, offset)| {
        file.parse::<usize>().is_ok() && offset.parse::<usize>().is_ok()
    })
}

/// A function of a built-in namespace written in Shiki (ADR 0291), such as
/// `std::webformat::encode`. The program did not write it, and a built-in
/// is no proof obligation of its caller, as before the move.
pub(crate) fn implicit(f: &shiki_syntax::Function) -> bool {
    shiki_syntax::implicit_member(&f.name.text).is_some()
}

fn selected(
    f: &shiki_syntax::Function,
    checked: &shiki_interpreter::Checked<'_>,
    strict: bool,
) -> bool {
    // A ghost fn is defined in SMT only after its own proof (ADR 0074). A
    // lemma call must establish the lemma's preconditions (ADR 0089).
    !synthesized(f, checked)
        && (strict
            || f.ghost
            || !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
            || annotated(&f.body)
            || f.body.any(&mut |e| checked.erased_call(e)))
}

/// The `try_from`, constructor and `value()` the compiler generates for a
/// record with an invariant or a newtype, and the layout conversions. They have no contracts, and every
/// call is translated at its call site, where the predicate's checks are
/// obligations of the caller (ADR 0092).
fn synthesized(f: &shiki_syntax::Function, checked: &shiki_interpreter::Checked<'_>) -> bool {
    use shiki_syntax::ExprKind;
    checked.is_invariant_ctor(f)
        // The conversions of `@bitfield` and `@packet` records (ADR 0108):
        // generated with no source text, so their names are synthetic.
        || f.name.span.is_synthetic()
        || matches!(&f.body.kind, ExprKind::Validated(..))
        || matches!(&f.body.kind, ExprKind::Field(_, field) if field.text == "@inner")
}

pub fn run(
    p: &Program,
    checked: &shiki_interpreter::Checked<'_>,
    ms: u32,
    json_output: bool,
    options: &crate::ProofOptions,
    sources: &[(String, String)],
    filter: Option<&str>,
) -> bool {
    if options.terms {
        return terms::run(p, checked, json_output, options, sources, ms);
    }
    let strict = options.strict;
    let certificate = options.emit || options.replay.is_some();
    let mut queries = vec![];
    let mut rows = vec![];
    let mut count = 0;
    let mut success = true;
    for f in p
        .functions
        .iter()
        .filter(|f| !f.name.text.contains("@default$") && !crate::prove::implicit(f))
        .chain(
            p.impls
                .iter()
                .filter(|i| !i.derived)
                .flat_map(|i| &i.methods),
        )
    {
        if argument_helper(&f.name.text)
            || filter.is_some_and(|pattern| {
                !f.name.text.contains(pattern) && !shown(&f.name.text).contains(pattern)
            })
        {
            continue;
        }
        // Layout conversions (ADR 0108) have no source text to report.
        if f.name.span.is_synthetic() {
            continue;
        }
        let selected = selected(f, checked, strict);
        let mut row = if !selected {
            json!({"status":"typed"})
        } else {
            count += 1;
            if !strict && !certificate {
                function(f, p, checked, ms)
            } else {
                match vc::generate(f, p, checked, strict, false) {
                    Ok(q) => {
                        let mut result = verify_group(f, &q, p, checked, strict, ms)
                            .unwrap_or_else(
                                |e| json!({"status":"unknown","reason":solver_failure(&e)}),
                            );
                        if certificate {
                            queries.push(json!({"name":f.name.text,"file":f.name.span.file,
                            "preconditions":q.admissible, "smtlib":q.smt}));
                        }
                        hint(&mut result, &q);
                        result["obligations"] = json!(q.obligations.len());
                        result
                    }
                    Err(error) => unsupported(error),
                }
            }
        };
        row["function"] = json!(shown(&f.name.text));
        counterexample::locate(&mut row, sources);
        if selected && row["status"] != "proven" {
            success = false;
        }
        rows.push(row);
    }
    let proofs = &checked.proofs;
    let assumed = proofs.iter().any(|p| !p.assumptions.is_empty());
    let status = if assumed {
        "unverified"
    } else if count == 0 && !proofs.is_empty() {
        "kernel_checked"
    } else if count == 0 {
        "typed"
    } else if success {
        "verified"
    } else {
        "unverified"
    };
    let ok = success && !assumed && (count != 0 || !proofs.is_empty());
    let scope = if strict {
        "all loaded functions and logical declarations"
    } else {
        "annotated functions"
    };
    // Certificates are reproducible proof obligations. Regenerate them from
    // checked sources on replay. Never execute text supplied in the file.
    if certificate && ok {
        let solver = if count == 0 {
            None
        } else {
            let Some(version) = Command::new("z3")
                .arg("-version")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .filter(|s| !s.trim().is_empty())
            else {
                eprintln!("SHK-K002 cannot identify the solver");
                return false;
            };
            Some(version.trim().to_owned())
        };
        let hashes = sources
            .iter()
            .map(|(_, s)| format!("sha256:{:x}", Sha256::digest(s.as_bytes())))
            .collect::<Vec<_>>();
        let terms = proofs
            .iter()
            .map(|p| json!({"name":p.name,"file":p.file,"rules":p.rules}))
            .collect::<Vec<_>>();
        let expected = json!({"schemaVersion":1,"compiler":env!("CARGO_PKG_VERSION"),
            "profile":if strict {"strict"}else{"verified"},"solver":solver,
            "trust":if count==0 {"kernel"}else{"solver-trusted"},
            "sources":hashes,"queries":queries,"theorems":terms});
        if options.emit {
            println!("{expected}");
            return true;
        }
        if let Some(path) = &options.replay
            && fs::read_to_string(path)
                .ok()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .as_ref()
                != Some(&expected)
        {
            eprintln!("SHK-K002 proof certificate mismatch");
            return false;
        }
    }
    if json_output || options.emit {
        let mut report = json!({"schemaVersion":1,"status":status,"scope":scope,"trust":"solver-trusted","solver":"Z3","functions":rows});
        if !proofs.is_empty() {
            report["theorems"] = crate::logic::report(proofs);
            if !strict {
                report["scope"] = json!("logical declarations and annotated functions");
            }
            if count == 0 {
                report["solver"] = Value::Null;
                report["trust"] = json!(if assumed { "assumed" } else { "kernel" });
            }
        }
        if strict {
            report["profile"] = json!("strict");
        }
        if options.replay.is_some() {
            report["certificateReplayed"] = json!(ok);
        }
        if options.emit {
            eprintln!("{report}");
        } else {
            println!("{report}");
        }
    } else {
        for row in rows {
            println!(
                "{}: {}",
                row["function"].as_str().unwrap(),
                row["status"].as_str().unwrap()
            );
            if let Some(reason) = row["reason"].as_str() {
                println!("  {reason}");
            }
            for line in counterexample::describe(&row, sources) {
                println!("  {line}");
            }
            for hint in row["hints"].as_array().into_iter().flatten() {
                println!("  hint: {}", hint["message"].as_str().unwrap_or_default());
            }
        }
        for p in proofs {
            if p.assumptions.is_empty() {
                println!("{}: kernel_checked", p.name);
            } else {
                println!("{}: assumed {:?}", p.name, p.assumptions);
            }
        }
        if count != 0 || proofs.is_empty() {
            println!("{status} ({count} functions, {scope}, solver-trusted)");
        }
    }
    ok
}

#[cfg(test)]
mod tests {
    use super::model_value;

    #[test]
    fn model_values_keep_doubled_quotes_inside_string_literals() {
        // SMT-LIB 2.6 writes a quote inside a string literal as `""`.
        let response = r#"((v0 "say ""hi"" (now)") (v1 |a b|) (v2 (- 3)))"#;
        assert_eq!(
            model_value(response, "v0").as_deref(),
            Some(r#""say ""hi"" (now)""#)
        );
        assert_eq!(model_value(response, "v1").as_deref(), Some("|a b|"));
        assert_eq!(model_value(response, "v2").as_deref(), Some("(- 3)"));
        assert_eq!(
            model_value(r#"((v0 """") (v1 1))"#, "v1").as_deref(),
            Some("1")
        );
    }
}
