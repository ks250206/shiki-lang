//! SMT is an explicit external trust boundary. Never treat an unavailable,
//! timed-out or unsupported query as a proof.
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
        .spawn()?;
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
                c => {
                    let mut atom = String::from(c);
                    let quote = match c {
                        '"' | '|' => Some(c),
                        _ => None,
                    };
                    while let Some(&next) = chars.peek() {
                        let done = match quote {
                            Some(q) => atom.len() > 1 && atom.ends_with(q),
                            None => next.is_whitespace() || next == '(' || next == ')',
                        };
                        if done {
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
        } else {
            json!({"status":"timeout"})
        }
    };
    let start = Instant::now();
    let run = |s: &str| solve(s, start, Duration::from_millis(ms.into()));
    if let Some(pre) = &q.admissible {
        match run(pre)?.as_deref().map(str::trim) {
            Some("sat") => (),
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
                Split::Unknown => {
                    Ok(json!({"status":"unknown","reason":"solver returned unknown"}))
                }
            };
        }
        Some(out) => out,
        None => return Ok(timeout()),
    };
    match output.trim() {
        "unsat" => Ok(json!({"status":"proven"})),
        "sat" => disprove(q, &q.smt, &run, &timeout),
        "unknown" => Ok(json!({"status":"unknown","reason":"solver returned unknown"})),
        _ => Ok(json!({"status":"unknown","reason":"invalid solver response"})),
    }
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

/// Read a counterexample from a satisfiable `script`: the input values,
/// every violated obligation and the ghost calls in one model.
fn disprove(
    q: &vc::Query,
    script: &str,
    run: &dyn Fn(&str) -> io::Result<Option<String>>,
    timeout: &dyn Fn() -> Value,
) -> io::Result<Value> {
    let names = q
        .inputs
        .iter()
        .filter_map(|i| i.split_once('=').map(|(_, v)| v.to_string()))
        .chain((0..q.obligations.len()).map(|i| format!("bad{i}")))
        .chain(q.calls.iter().map(|(_, _, term)| term.clone()))
        .collect::<Vec<_>>()
        .join(" ");
    let Some(values) = run(&format!("{script}(get-value ({names}))\n"))? else {
        return Ok(timeout());
    };
    if !values.starts_with("sat\n") {
        return Ok(json!({"status":"unknown","reason":"no model"}));
    }
    let failures = q
        .obligations
        .iter()
        .enumerate()
        .filter(|(i, _)| values.contains(&format!("(bad{i} true)")))
        .map(|(_, (kind, span))| json!({"kind":kind,"file":span.file,"startByte":span.start}))
        .collect::<Vec<_>>();
    let model = values[4..].trim();
    let mut counterexample =
        json!({"parameters":q.inputs,"constructors":q.constructors,"model":model});
    if !q.calls.is_empty() {
        // Ghost calls with their values in this model (ADR 0074).
        counterexample["calls"] = q
            .calls
            .iter()
            .map(|(name, span, term)| {
                json!({"function":name,"file":span.file,"startByte":span.start,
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
                report["dependency"] = json!(name);
                return Ok(report);
            }
        };
        let left = Duration::from_millis(ms.into()).saturating_sub(start.elapsed());
        let report = verify(&dependency, left.as_millis() as u32)?;
        if report["status"] != "proven" {
            return Ok(
                json!({"status":"unknown","dependency":name,"reason":"recursive contract was not established","cause":report}),
            );
        }
        pending.extend(dependency.dependencies);
    }
    Ok(result)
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
                .unwrap_or_else(|e| json!({"status":"unknown","reason":format!("Z3: {e}")}));
            result["obligations"] = json!(q.obligations.len());
            result
        }
        Err(error) => unsupported(error),
    }
}

fn selected(f: &shiki_syntax::Function, strict: bool) -> bool {
    // A ghost fn is defined in SMT only after its own proof (ADR 0074).
    strict
        || f.ghost
        || !f.requires.is_empty()
        || !f.ensures.is_empty()
        || f.decreases.is_some()
        || annotated(&f.body)
}

pub fn run(
    p: &Program,
    checked: &shiki_interpreter::Checked<'_>,
    ms: u32,
    json_output: bool,
    options: &crate::ProofOptions,
    sources: &[(String, String)],
) -> bool {
    if options.terms {
        return terms::run(p, checked, json_output, options, sources);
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
        .chain(p.impls.iter().flat_map(|i| &i.methods))
    {
        let selected = selected(f, strict);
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
                                |e| json!({"status":"unknown","reason":format!("Z3: {e}")}),
                            );
                        if certificate {
                            queries.push(json!({"name":f.name.text,"file":f.name.span.file,
                            "preconditions":q.admissible, "smtlib":q.smt}));
                        }
                        result["obligations"] = json!(q.obligations.len());
                        result
                    }
                    Err(error) => unsupported(error),
                }
            }
        };
        row["function"] = json!(f.name.text);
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
            if let Some(model) = row.get("counterexample") {
                println!("  {} {model}", row["violations"]);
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
