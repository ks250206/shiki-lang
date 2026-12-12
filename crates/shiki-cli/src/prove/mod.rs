//! SMT is an explicit external trust boundary. Never treat an unavailable,
//! timed-out or unsupported query as a proof.
mod vc;
use serde_json::{Value, json};
use shiki_syntax::{Expr, ExprKind, Program, Statement};
use std::{
    fs,
    io::{self, Read, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn annotated(e: &Expr) -> bool {
    use ExprKind::*;
    match &e.kind {
        Block(stmts, tail) => {
            stmts.iter().any(|s| match s {
                Statement::Assert(_) => true,
                Statement::Bind(_, _, value)
                | Statement::Let { value, .. }
                | Statement::Discard(value) => annotated(value),
                Statement::Assign(_, i, _, v) => {
                    i.as_deref().is_some_and(annotated) || annotated(v)
                }
            }) || tail.as_deref().is_some_and(annotated)
        }
        While(c, s, b) | For(_, c, s, b) => {
            !s.invariants.is_empty() || s.decreases.is_some() || annotated(c) || annotated(b)
        }
        If(c, y, n) => annotated(c) || annotated(y) || n.as_deref().is_some_and(annotated),
        Match(v, arms) => {
            annotated(v)
                || arms
                    .iter()
                    .any(|a| annotated(&a.body) || a.guard.as_ref().is_some_and(annotated))
        }
        Struct(_, fields) | Validated(_, fields) => fields.iter().any(|(_, v)| annotated(v)),
        Call(_, a) | Array(a) => a.iter().any(annotated),
        Method(v, _, a) | Apply(v, a) => annotated(v) || a.iter().any(annotated),
        Index(x, y) | Binary(_, x, y) => annotated(x) || annotated(y),
        Closure(c) => annotated(&c.body),
        Construct(_, x, _) | Unary(_, x) | Field(x, _) | Try(x) | Return(Some(x)) => annotated(x),
        Break | Continue | Lit(_) | Var(_) | Return(None) => false,
    }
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
fn verify(q: &vc::Query, ms: u32) -> io::Result<Value> {
    let start = Instant::now();
    let run = |s: &str| solve(s, start, Duration::from_millis(ms.into()));
    let Some(output) = run(&q.smt)? else {
        return Ok(json!({"status":"timeout"}));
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
                return Ok(json!({"status":"timeout"}));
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
pub fn run(
    p: &Program,
    checked: &shiki_interpreter::Checked<'_>,
    ms: u32,
    json_output: bool,
) -> bool {
    let mut rows = vec![];
    let mut count = 0;
    let mut success = true;
    for f in p
        .functions
        .iter()
        .chain(p.impls.iter().flat_map(|i| &i.methods))
    {
        let selected = !f.requires.is_empty()
            || !f.ensures.is_empty()
            || f.decreases.is_some()
            || annotated(&f.body);
        let mut row = if !selected {
            json!({"status":"typed"})
        } else {
            count += 1;
            match vc::generate(f, p, checked) {
                Ok(q) => {
                    let mut result = verify(&q, ms).unwrap_or_else(
                        |e| json!({"status":"unknown","reason":format!("Z3: {e}")}),
                    );
                    result["obligations"] = json!(q.obligations.len());
                    result
                }
                Err(reason) => json!({"status":"unknown","reason":reason}),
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
    if json_output {
        let mut report = json!({"schemaVersion":1,"status":status,"scope":"annotated functions","trust":"solver-trusted","solver":"Z3","functions":rows});
        if !proofs.is_empty() {
            report["theorems"] = crate::logic::report(proofs);
            report["scope"] = json!("logical declarations and annotated functions");
            if count == 0 {
                report["solver"] = Value::Null;
                report["trust"] = json!(if assumed { "assumed" } else { "kernel" });
            }
        }
        println!("{report}");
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
            println!("{status} ({count} annotated functions, solver-trusted)");
        }
    }
    success && !assumed && (count != 0 || !proofs.is_empty())
}
