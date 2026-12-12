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

/// Visit every expression, including contract expressions nested in loops.
/// The same traversal selects annotated bodies and discovers direct calls.
fn any_expr(e: &Expr, predicate: &mut impl FnMut(&Expr) -> bool) -> bool {
    use ExprKind::*;
    if predicate(e) {
        return true;
    }
    let mut visit = |child: &Expr| any_expr(child, predicate);
    match &e.kind {
        Block(stmts, tail) => {
            stmts.iter().any(|s| match s {
                Statement::Assert(value)
                | Statement::Bind(_, _, value)
                | Statement::Let { value, .. }
                | Statement::Discard(value) => visit(value),
                Statement::Assign(_, i, _, v) => i.as_deref().is_some_and(&mut visit) || visit(v),
            }) || tail.as_deref().is_some_and(visit)
        }
        While(c, s, b) | For(_, c, s, b) => {
            s.invariants.iter().any(&mut visit)
                || s.decreases.as_ref().is_some_and(&mut visit)
                || visit(c)
                || visit(b)
        }
        If(c, y, n) => visit(c) || visit(y) || n.as_deref().is_some_and(visit),
        Match(v, arms) => {
            visit(v)
                || arms
                    .iter()
                    .any(|a| visit(&a.body) || a.guard.as_ref().is_some_and(&mut visit))
        }
        Struct(_, fields) | Validated(_, fields) => fields.iter().any(|(_, v)| visit(v)),
        Call(_, a) | Array(a) => a.iter().any(visit),
        Method(v, _, a) | Apply(v, a) => visit(v) || a.iter().any(visit),
        Index(x, y) | Binary(_, x, y) => visit(x) || visit(y),
        Closure(c) => visit(&c.body),
        Quantifier(_, _, _, body) => visit(body),
        Construct(_, x, _)
        | Unary(_, x)
        | Field(x, _)
        | Try(x)
        | Return(Some(x))
        | Break(Some(x)) => visit(x),
        Break(None) | Continue | Lit(_) | Var(_) | Return(None) => false,
    }
}

fn annotated(e: &Expr) -> bool {
    any_expr(e, &mut |e| match &e.kind {
        ExprKind::Block(stmts, _) => stmts.iter().any(|s| matches!(s, Statement::Assert(_))),
        ExprKind::While(_, s, _) | ExprKind::For(_, _, s, _) => {
            !s.invariants.is_empty() || s.decreases.is_some()
        }
        _ => false,
    })
}

fn solve(script: &str, start: Instant, limit: Duration) -> io::Result<Option<String>> {
    if start.elapsed() >= limit {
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
        if start.elapsed() >= limit {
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
    let Some(output) = run(&q.smt)? else {
        return Ok(timeout());
    };
    match output.trim() {
        "unsat" => Ok(json!({"status":"proven"})),
        "sat" => {
            let names = q
                .inputs
                .iter()
                .filter_map(|i| i.split_once('=').map(|(_, v)| v.to_string()))
                .chain((0..q.obligations.len()).map(|i| format!("bad{i}")))
                .collect::<Vec<_>>()
                .join(" ");
            let Some(values) = run(&format!("{}(get-value ({}))\n", q.smt, names))? else {
                return Ok(timeout());
            };
            if !values.starts_with("sat\n") {
                return Ok(json!({"status":"unknown","reason":"no model"}));
            }
            let failures=q.obligations.iter().enumerate().filter(|(i,_)|values.contains(&format!("(bad{i} true)")))
                .map(|(_, (kind,span))|json!({"kind":kind,"file":span.file,"startByte":span.start})).collect::<Vec<_>>();
            Ok(
                json!({"status":"disproven","violations":failures,"counterexample":{"parameters":q.inputs,"constructors":q.constructors,"model":values[4..].trim()}}),
            )
        }
        "unknown" => Ok(json!({"status":"unknown","reason":"solver returned unknown"})),
        _ => Ok(json!({"status":"unknown","reason":"invalid solver response"})),
    }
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
    strict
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
