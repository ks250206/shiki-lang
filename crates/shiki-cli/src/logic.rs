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
    #[serde(default)]
    temporal: Vec<Property>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Property {
    op: Operator,
    states: Vec<String>,
}
#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "UPPERCASE")]
enum Operator {
    Ag,
    Af,
    Agaf,
}

type Parents<'a> = BTreeMap<&'a str, Option<&'a str>>;
fn prefix<'a>(parents: &Parents<'a>, mut state: &'a str) -> Vec<&'a str> {
    let mut trace = vec![state];
    while let Some(prev) = parents[state] {
        trace.push(prev);
        state = prev;
    }
    trace.reverse();
    trace
}

// AF fails iff a maximal path can avoid all targets. Search the subgraph
// without them for a terminal or back edge. The explicit stack allows long
// chains. For AG AF, start a search at every reachable state, reusing the
// nodes already proved safe. An exit from a cycle implies no fairness.
fn violation<'a>(
    property: &Property,
    edges: &BTreeMap<&'a str, Vec<&'a str>>,
    parents: &Parents<'a>,
    reachable: &[&'a str],
) -> Option<Value> {
    let targets: BTreeSet<_> = property.states.iter().map(String::as_str).collect();
    let roots = match property.op {
        Operator::Ag => {
            let &bad = reachable.iter().find(|&&n| !targets.contains(n))?;
            return Some(json!({"trace": prefix(parents, bad), "witness": "outside"}));
        }
        Operator::Af => &reachable[..1],
        Operator::Agaf => reachable,
    };
    let mut done = BTreeSet::new();
    for &root in roots {
        if targets.contains(root) || done.contains(root) {
            continue;
        }
        let mut stack = vec![(root, 0)];
        let mut active = BTreeMap::from([(root, 0usize)]);
        while let Some(&mut (state, ref mut index)) = stack.last_mut() {
            let successors = &edges[state];
            if successors.is_empty() {
                let mut trace = prefix(parents, root);
                let start = trace.len() - 1;
                trace.extend(stack.iter().skip(1).map(|&(n, _)| n));
                return Some(json!({"trace": trace, "from": start, "witness": "terminal"}));
            }
            let Some(&next) = successors.get(*index) else {
                done.insert(state);
                active.remove(state);
                stack.pop();
                continue;
            };
            *index += 1;
            if done.contains(next) || targets.contains(next) {
                continue;
            }
            if let Some(&pos) = active.get(next) {
                let mut trace = prefix(parents, root);
                let start = trace.len() - 1;
                trace.extend(stack.iter().skip(1).map(|&(n, _)| n));
                trace.push(next);
                return Some(
                    json!({"trace": trace, "from": start, "loopStart": start + pos, "witness": "cycle"}),
                );
            }
            active.insert(next, stack.len());
            stack.push((next, 0));
        }
    }
    None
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
        || m.temporal.len() > 32
        || m.temporal
            .iter()
            .any(|p| p.states.is_empty() || p.states.len() > 65536)
    {
        return Err("SHK-M001 invalid schema, duplicate or empty state, or model too large".into());
    }
    let terminal: BTreeSet<_> = m.terminal.iter().map(String::as_str).collect();
    let forbidden: BTreeSet<_> = m.forbidden.iter().map(String::as_str).collect();
    for n in m
        .terminal
        .iter()
        .chain(&m.forbidden)
        .chain(m.temporal.iter().flat_map(|p| &p.states))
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
    let mut reachable = vec![];
    while let Some(state) = queue.pop_front() {
        reachable.push(state);
        let deadlock = edges[state].is_empty() && !terminal.contains(state);
        if forbidden.contains(state) || deadlock {
            let trace = prefix(&parents, state);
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
    for (i, property) in m.temporal.iter().enumerate() {
        if let Some(mut witness) = violation(property, &edges, &parents, &reachable) {
            witness["schemaVersion"] = json!(1);
            witness["status"] = json!("violation");
            witness["reason"] = json!("temporal");
            witness["property"] = json!(property);
            witness["propertyIndex"] = json!(i);
            return Ok((witness, false));
        }
    }
    let mut report = json!({"schemaVersion":1,"status":"safe","scope":"finite reachability and deadlocks",
        "reachable":parents.keys().collect::<Vec<_>>(),"totalStates":edges.len()});
    if !m.temporal.is_empty() {
        report["scope"] =
            json!("finite reachability, deadlocks and temporal properties without fairness");
        report["temporal"] = json!(m.temporal);
    }
    Ok((report, true))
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

#[cfg(test)]
mod tests {
    use super::*;

    // Compare the witness search against the least fixed point of AF for
    // every three-state graph and every nonempty target set.
    #[test]
    fn temporal_search_agrees_with_fixed_points() {
        let names = ["a", "b", "c"];
        for graph in 0..512 {
            let edges: BTreeMap<_, Vec<_>> = names
                .iter()
                .enumerate()
                .map(|(i, &n)| {
                    (
                        n,
                        (0..3)
                            .filter(|j| graph & (1 << (3 * i + j)) != 0)
                            .map(|j| names[j])
                            .collect(),
                    )
                })
                .collect();
            let mut reachable = vec![names[0]];
            let mut parents = BTreeMap::from([(names[0], None)]);
            let mut i = 0;
            while i < reachable.len() {
                let current = reachable[i];
                for &child in &edges[current] {
                    if let std::collections::btree_map::Entry::Vacant(slot) = parents.entry(child) {
                        slot.insert(Some(current));
                        reachable.push(child);
                    }
                }
                i += 1;
            }
            for mask in 1..8 {
                let targets: BTreeSet<_> = (0..3)
                    .filter(|i| mask & (1 << i) != 0)
                    .map(|i| names[i])
                    .collect();
                let mut af = targets.clone();
                for _ in 0..3 {
                    for n in names {
                        if !edges[n].is_empty() && edges[n].iter().all(|v| af.contains(v)) {
                            af.insert(n);
                        }
                    }
                }
                for (op, expected) in [
                    (Operator::Ag, reachable.iter().all(|v| targets.contains(v))),
                    (Operator::Af, af.contains(names[0])),
                    (Operator::Agaf, reachable.iter().all(|v| af.contains(v))),
                ] {
                    let p = Property {
                        op,
                        states: targets.iter().map(|s| s.to_string()).collect(),
                    };
                    let witness = violation(&p, &edges, &parents, &reachable);
                    assert_eq!(
                        witness.is_none(),
                        expected,
                        "graph={graph} mask={mask} {}",
                        json!(p)
                    );
                    if let Some(w) = witness {
                        let trace: Vec<_> = w["trace"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .map(|v| v.as_str().unwrap())
                            .collect();
                        assert_eq!(trace[0], names[0]);
                        assert!(
                            trace
                                .windows(2)
                                .all(|pair| edges[pair[0]].contains(&pair[1]))
                        );
                        let last = *trace.last().unwrap();
                        if matches!(op, Operator::Ag) {
                            assert!(!targets.contains(last));
                        } else {
                            let start = w["from"].as_u64().unwrap() as usize;
                            assert!(trace[start..].iter().all(|s| !targets.contains(s)));
                            if let Some(pos) = w["loopStart"].as_u64() {
                                assert_eq!(trace[pos as usize], last);
                                assert!((start..trace.len() - 1).contains(&(pos as usize)));
                            } else {
                                assert!(edges[last].is_empty());
                            }
                        }
                    }
                }
            }
        }
    }
}
