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

struct Machine {
    states: Vec<String>,
    initial: String,
    transitions: Vec<[String; 2]>,
    terminal: Vec<String>,
    forbidden: Vec<String>,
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

fn invalid(message: impl std::fmt::Display) -> String {
    format!("SHK-M005 {message}")
}

fn kind(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

fn name(v: &Value, at: &str) -> Result<String> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| invalid(format!("{at}: expected a state name, found {}", kind(v))))
}

fn list<T>(v: &Value, at: &str, item: impl Fn(&Value, &str) -> Result<T>) -> Result<Vec<T>> {
    v.as_array()
        .ok_or_else(|| invalid(format!("{at}: expected an array, found {}", kind(v))))?
        .iter()
        .enumerate()
        .map(|(i, v)| item(v, &format!("{at}[{i}]")))
        .collect()
}

/// The object at `at` with exactly the keys `required`, and maybe `optional`.
fn object<'a>(
    v: &'a Value,
    at: &str,
    required: &[&str],
    optional: &[&str],
) -> Result<&'a serde_json::Map<String, Value>> {
    let map = v
        .as_object()
        .ok_or_else(|| invalid(format!("{at}: expected an object, found {}", kind(v))))?;
    if let Some(key) = required.iter().find(|key| !map.contains_key(**key)) {
        return Err(invalid(format!("{at}: missing \"{key}\"")));
    }
    let known = || required.iter().chain(optional).copied();
    if let Some(key) = map.keys().find(|key| !known().any(|k| k == *key)) {
        let hint = shiki_syntax::suggest::did_you_mean(key, known());
        return Err(invalid(format!("{at}: unknown key \"{key}\"{hint}")));
    }
    Ok(map)
}

/// `["draft", "review"]`, or a transition of `std.fsm` as `Json.encode` writes
/// it. The event does not affect which states can be reached.
fn edge(v: &Value, at: &str) -> Result<[String; 2]> {
    match v {
        Value::Array(pair) => match pair.as_slice() {
            [from, to] => Ok([
                name(from, &format!("{at}[0]"))?,
                name(to, &format!("{at}[1]"))?,
            ]),
            _ => Err(invalid(format!(
                "{at}: expected [\"FROM\", \"TO\"], found an array of length {}",
                pair.len()
            ))),
        },
        Value::Object(_) => {
            let map = object(v, at, &["from", "to"], &["event"])?;
            if let Some(event) = map.get("event").filter(|e| !e.is_string()) {
                let found = kind(event);
                return Err(invalid(format!(
                    "{at}.event: expected a string, found {found}"
                )));
            }
            Ok([
                name(&map["from"], &format!("{at}.from"))?,
                name(&map["to"], &format!("{at}.to"))?,
            ])
        }
        _ => Err(invalid(format!(
            "{at}: expected [\"FROM\", \"TO\"] or {{\"from\", \"event\", \"to\"}}, found {}",
            kind(v)
        ))),
    }
}

fn property(v: &Value, at: &str) -> Result<Property> {
    let map = object(v, at, &["op", "states"], &[])?;
    let op = Operator::deserialize(&map["op"])
        .map_err(|_| invalid(format!("{at}.op: expected \"AG\", \"AF\" or \"AGAF\"")))?;
    let states = list(&map["states"], &format!("{at}.states"), name)?;
    Ok(Property { op, states })
}

fn machine(text: &str) -> Result<Machine> {
    let doc: Value =
        serde_json::from_str(text).map_err(|e| invalid(format!("invalid JSON: {e}")))?;
    let required = [
        "schemaVersion",
        "states",
        "initial",
        "transitions",
        "terminal",
        "forbidden",
    ];
    let map = object(&doc, "model", &required, &["temporal"])?;
    if map["schemaVersion"] != 1 {
        let found = &map["schemaVersion"];
        return Err(invalid(format!("schemaVersion: expected 1, found {found}")));
    }
    Ok(Machine {
        states: list(&map["states"], "states", name)?,
        initial: name(&map["initial"], "initial")?,
        transitions: list(&map["transitions"], "transitions", edge)?,
        terminal: list(&map["terminal"], "terminal", name)?,
        forbidden: list(&map["forbidden"], "forbidden", name)?,
        temporal: map
            .get("temporal")
            .map_or(Ok(vec![]), |v| list(v, "temporal", property))?,
    })
}

fn model(file: &str) -> Result<(Value, bool)> {
    let m = machine(&read(file).map_err(|e| invalid(format!("cannot read the file: {e}")))?)?;
    let mut edges: BTreeMap<&str, Vec<&str>> =
        m.states.iter().map(|n| (n.as_str(), vec![])).collect();
    if edges.contains_key("") {
        return Err(invalid("states: a state name must not be empty"));
    }
    if edges.len() != m.states.len() {
        let mut seen = BTreeSet::new();
        let twice = m.states.iter().find(|s| !seen.insert(*s));
        let twice = twice.map_or("", String::as_str);
        return Err(invalid(format!("states: duplicate state '{twice}'")));
    }
    if let Some(i) = m.temporal.iter().position(|p| p.states.is_empty()) {
        return Err(invalid(format!(
            "temporal[{i}].states: expected at least one state"
        )));
    }
    if m.states.len() > 65536
        || m.transitions.len() > 262144
        || m.temporal.len() > 32
        || m.temporal.iter().any(|p| p.states.len() > 65536)
    {
        return Err(invalid(
            "the model is too large: at most 65536 states, 262144 transitions and 32 temporal properties",
        ));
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
            let hint = shiki_syntax::suggest::did_you_mean(n, edges.keys().copied());
            return Err(invalid(format!("unknown state '{n}'{hint}")));
        }
    }
    for [from, to] in &m.transitions {
        if terminal.contains(from.as_str()) {
            return Err(invalid(format!(
                "terminal state '{from}' has an outgoing transition to '{to}'"
            )));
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
    let mut json = false;
    let mut rest = args.iter().map(String::as_str);
    let mut args = vec![];
    while let Some(arg) = rest.next() {
        match arg {
            "--json" | "--format=json" => json = true,
            "--format" if rest.clone().next() == Some("json") => {
                rest.next();
                json = true;
            }
            _ => args.push(arg),
        }
    }
    let result = match args.as_slice() {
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
        Err(e) if args[0] == "model" => {
            let message = e.strip_prefix("SHK-M005 ").unwrap_or(&e);
            let file = args[1];
            if json {
                eprintln!(
                    "{}",
                    json!({"schemaVersion":1,"status":"rejected","severity":"error",
                        "code":"SHK-M005","message":message,
                        "span":{"file":file,"startByte":0,"endByte":0},"suggestedFixes":[]})
                );
            } else {
                eprintln!("{file}: error[SHK-M005]: {message}");
            }
            ExitCode::FAILURE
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
