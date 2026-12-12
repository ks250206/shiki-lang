//! Replayable natural equality proofs and finite graph checks have distinct reports.
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use shiki_interpreter::{
    check,
    kernel::{self, Judgment, Rule},
};
use shiki_syntax::{Diagnostic, parse};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    fs,
    process::ExitCode,
};

type Result<T> = std::result::Result<T, String>;
fn diagnostic(d: Diagnostic) -> String {
    format!("{} at byte {}: {}", d.code, d.span.start, d.message)
}
fn read(path: &str) -> Result<String> {
    fs::read_to_string(path).map_err(|e| e.to_string())
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Certificate {
    schema_version: u32,
    revision: String,
    terms: BTreeMap<String, Vec<Rule>>,
}

pub fn report(proofs: &[Judgment]) -> Value {
    Value::Array(
        proofs
            .iter()
            .map(|p| {
                json!({
                    "name":p.name,"file":p.file,"axioms":p.assumptions,
                    "status":if p.assumptions.is_empty(){"kernel_checked"}else{"assumed"}
                })
            })
            .collect(),
    )
}
fn proof(file: &str, opts: &[&str]) -> Result<(Value, bool)> {
    let text = read(file)?;
    let program = parse(&text).map_err(diagnostic)?;
    if !program.imports.is_empty() || program.proofs.is_empty() {
        return Err("SHK-K002 expected a standalone file containing logical declarations".into());
    }
    let checked = check(&program).map_err(diagnostic)?;
    let revision = format!("sha256:{:x}", Sha256::digest(text.as_bytes()));
    let judgments = match opts {
        ["--certificate", path] => {
            let cert: Certificate =
                serde_json::from_str(&read(path)?).map_err(|e| format!("SHK-K002 {e}"))?;
            if cert.schema_version != 1 || cert.revision != revision {
                return Err("SHK-K002 certificate version or source mismatch".into());
            }
            kernel::verify(&program, Some(&cert.terms)).map_err(diagnostic)?
        }
        ["--emit-certificate"] => {
            if checked.proofs.iter().any(|j| !j.assumptions.is_empty()) {
                return Err("SHK-K002 cannot export a proof with axioms".into());
            }
            let terms = checked
                .proofs
                .into_iter()
                .map(|j| (j.name, j.rules))
                .collect();
            let cert = Certificate {
                schema_version: 1,
                revision,
                terms,
            };
            return Ok((serde_json::to_value(cert).map_err(|e| e.to_string())?, true));
        }
        [] => checked.proofs,
        _ => return Err("invalid kernel options".into()),
    };
    let ok = judgments.iter().all(|j| j.assumptions.is_empty());
    Ok((
        json!({"schemaVersion":1,"status":if ok{"kernel_checked"}else{"assumed"},
        "scope":"logical declarations","revision":revision,"theorems":report(&judgments)}),
        ok,
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Machine {
    schema_version: u32,
    states: Vec<String>,
    initial: String,
    transitions: Vec<[String; 2]>,
    terminal: Vec<String>,
    forbidden: Vec<String>,
}
fn model(file: &str) -> Result<(Value, bool)> {
    let m: Machine = serde_json::from_str(&read(file)?).map_err(|e| format!("SHK-M001 {e}"))?;
    let mut edges: BTreeMap<&str, Vec<&str>> =
        m.states.iter().map(|n| (n.as_str(), vec![])).collect();
    if m.schema_version != 1
        || edges.len() != m.states.len()
        || edges.contains_key("")
        || m.states.len() > 65536
        || m.transitions.len() > 262144
    {
        return Err("SHK-M001 invalid schema, duplicate or empty state, or model too large".into());
    }
    let terminal: BTreeSet<_> = m.terminal.iter().map(String::as_str).collect();
    let forbidden: BTreeSet<_> = m.forbidden.iter().map(String::as_str).collect();
    for n in m
        .terminal
        .iter()
        .chain(&m.forbidden)
        .chain([&m.initial])
        .chain(m.transitions.iter().flatten())
    {
        if !edges.contains_key(n.as_str()) {
            return Err(format!("SHK-M001 unknown state '{n}'"));
        }
    }
    for [from, to] in &m.transitions {
        if terminal.contains(from.as_str()) {
            return Err("SHK-M001 terminal state has outgoing transitions".into());
        }
        edges.get_mut(from.as_str()).unwrap().push(to);
    }
    let start = m.initial.as_str();
    let mut queue = VecDeque::from([start]);
    let mut parents = BTreeMap::from([(start, None)]);
    while let Some(state) = queue.pop_front() {
        let deadlock = edges[state].is_empty() && !terminal.contains(state);
        if forbidden.contains(state) || deadlock {
            let mut trace = vec![state];
            let mut cursor = state;
            while let Some(prev) = parents[cursor] {
                trace.push(prev);
                cursor = prev;
            }
            trace.reverse();
            let reason = if forbidden.contains(state) {
                "forbidden"
            } else {
                "deadlock"
            };
            return Ok((
                json!({"schemaVersion":1,"status":"violation","reason":reason,"trace":trace}),
                false,
            ));
        }
        for &next in &edges[state] {
            if let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(next) {
                slot.insert(Some(state));
                queue.push_back(next);
            }
        }
    }
    Ok((
        json!({"schemaVersion":1,"status":"safe","scope":"finite reachability and deadlocks",
        "reachable":parents.keys().collect::<Vec<_>>(),"totalStates":edges.len()}),
        true,
    ))
}

pub fn command(args: &[String]) -> ExitCode {
    let args = args.iter().map(String::as_str).collect::<Vec<_>>();
    let args = args.strip_suffix(&["--format", "json"]).unwrap_or(&args);
    let result = match args {
        ["kernel", file, opts @ ..] => proof(file, opts),
        ["model", file] => model(file),
        _ => return super::usage(),
    };
    match result {
        Ok((doc, ok)) => {
            println!("{doc}");
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!(
                "{}",
                json!({"schemaVersion":1,"status":"rejected","message":e})
            );
            ExitCode::FAILURE
        }
    }
}
