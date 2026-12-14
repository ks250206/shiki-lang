//! Edition snapshots contain the portable API, independent of host and build flags.
use crate::{DIAGNOSTIC_SCHEMA, package::LOCK_SCHEMA};
use serde::{Deserialize, Serialize};
use shiki_interpreter::{ABI_VERSION, PRELUDE_TYPES, PRELUDE_VALUES, prelude};
use shiki_syntax::{Diagnostic, EDITION, EFFECTS, Fallible, OPERATORS, RESERVED, Span};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snapshot {
    schema_version: u32,
    edition: String,
    abi_version: u32,
    diagnostic_schema: u32,
    lock_schema: u32,
    reserved: BTreeSet<String>,
    effects: BTreeSet<String>,
    operators: BTreeMap<String, u8>,
    types: BTreeSet<String>,
    values: BTreeSet<String>,
    methods: BTreeMap<String, String>,
}

fn current() -> Snapshot {
    fn set(items: &[&str]) -> BTreeSet<String> {
        items.iter().map(|s| s.to_string()).collect()
    }
    Snapshot {
        schema_version: 1,
        edition: EDITION.into(),
        abi_version: ABI_VERSION,
        diagnostic_schema: DIAGNOSTIC_SCHEMA,
        lock_schema: LOCK_SCHEMA,
        reserved: set(RESERVED),
        effects: set(EFFECTS),
        operators: OPERATORS
            .iter()
            .map(|(op, n)| (op.to_string(), *n))
            .collect(),
        types: set(PRELUDE_TYPES),
        values: set(PRELUDE_VALUES),
        methods: prelude::signatures(),
    }
}

/// What differs between two sets: `removed a, b; added c`.
fn set_change(old: &BTreeSet<String>, new: &BTreeSet<String>, added: bool) -> String {
    let list = |items: Vec<&String>| {
        let shown: Vec<_> = items.iter().take(10).map(|s| s.as_str()).collect();
        let more = items.len().saturating_sub(10);
        let mut text = shown.join(", ");
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
        text
    };
    let removed: Vec<_> = old.difference(new).collect();
    let extra: Vec<_> = new.difference(old).collect();
    let mut parts = vec![];
    if !removed.is_empty() {
        parts.push(format!("removed {}", list(removed)));
    }
    if added && !extra.is_empty() {
        parts.push(format!("added {}", list(extra)));
    }
    parts.join("; ")
}

/// What differs between two operator tables: each changed, removed or
/// added operator with its precedence.
fn operator_change(old: &BTreeMap<String, u8>, new: &BTreeMap<String, u8>) -> String {
    let mut parts = vec![];
    for (op, level) in old {
        match new.get(op) {
            None => parts.push(format!("removed {op}")),
            Some(now) if now != level => parts.push(format!("{op} precedence {level} -> {now}")),
            _ => {}
        }
    }
    for op in new.keys().filter(|op| !old.contains_key(*op)) {
        parts.push(format!("added {op}"));
    }
    parts.join("; ")
}

/// Each incompatible surface with what changed, as in
/// `reserved (added async)` or `methods.Int.abs (fn() -> Int -> removed)`.
fn changes(old: &Snapshot, new: &Snapshot) -> Vec<String> {
    let mut changes = vec![];
    // Two adjacent stars were never a valid expression in Edition 2026.
    // Permit this one new token on older snapshots, keeping every old
    // operator and precedence mandatory (including an existing ** entry).
    let mut operators = old.operators.clone();
    operators.entry("**".to_owned()).or_insert(14);
    // Likewise `==` directly followed by `>` never parsed: implication (ADR 0073).
    operators.entry("==>".to_owned()).or_insert(3);
    let number = |a: u32, b: u32| format!("{a} -> {b}");
    // Adding a reserved name can break an otherwise unchanged source file.
    for (key, same, detail) in [
        (
            "schemaVersion",
            old.schema_version == new.schema_version,
            number(old.schema_version, new.schema_version),
        ),
        (
            "edition",
            old.edition == new.edition,
            format!("{} -> {}", old.edition, new.edition),
        ),
        (
            "abiVersion",
            old.abi_version == new.abi_version,
            number(old.abi_version, new.abi_version),
        ),
        (
            "diagnosticSchema",
            old.diagnostic_schema == new.diagnostic_schema,
            number(old.diagnostic_schema, new.diagnostic_schema),
        ),
        (
            "lockSchema",
            old.lock_schema == new.lock_schema,
            number(old.lock_schema, new.lock_schema),
        ),
        (
            "reserved",
            old.reserved == new.reserved,
            set_change(&old.reserved, &new.reserved, true),
        ),
        (
            "effects",
            old.effects.is_subset(&new.effects),
            set_change(&old.effects, &new.effects, false),
        ),
        (
            "operators",
            operators == new.operators,
            operator_change(&operators, &new.operators),
        ),
        (
            "types",
            old.types == new.types,
            set_change(&old.types, &new.types, true),
        ),
        (
            "values",
            old.values == new.values,
            set_change(&old.values, &new.values, true),
        ),
    ] {
        if !same {
            changes.push(format!("{key} ({detail})"));
        }
    }
    for (name, signature) in &old.methods {
        match new.methods.get(name) {
            Some(now) if now == signature => {}
            Some(now) => changes.push(format!("methods.{name} ({signature} -> {now})")),
            None => changes.push(format!("methods.{name} ({signature} -> removed)")),
        }
    }
    changes
}

pub fn run(baseline: Option<&Path>) -> Fallible<()> {
    let snapshot = current();
    let Some(path) = baseline else {
        println!("{}", serde_json::to_string_pretty(&snapshot).unwrap());
        return Ok(());
    };
    let invalid = |msg: String| Diagnostic::new("SHK-B003", Span::default(), msg);
    let info = fs::metadata(path).map_err(|e| invalid(e.to_string()))?;
    if !info.is_file() || info.len() > 1024 * 1024 {
        return Err(invalid(
            "expected a compatibility snapshot up to 1 MiB".into(),
        ));
    }
    let input = fs::File::open(path).map_err(|e| invalid(e.to_string()))?;
    let baseline: Snapshot =
        serde_json::from_reader(input.take(1024 * 1024 + 1)).map_err(|e| invalid(e.to_string()))?;
    let diff = changes(&baseline, &snapshot);
    if !diff.is_empty() {
        return Err(invalid(format!(
            "incompatible surfaces: {}",
            diff.join("; ")
        )));
    }
    println!(
        "{}",
        serde_json::json!({"schemaVersion":1,"edition":EDITION,"compatible":true,"methodsChecked":baseline.methods.len()})
    );
    Ok(())
}
