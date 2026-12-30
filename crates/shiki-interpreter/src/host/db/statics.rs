//! `shiki check --policy FILE` (ADR 0210): each `Db.*` call whose database
//! and statement names are string literals, against the databases and
//! approved statements of the policy. Statement names, parameter counts
//! and, for a SQLite file that exists, the result columns and whether the
//! statement returns rows.
use super::Grant;
use crate::{check::Checked, codec::Shape, host::Policy, types::Ty};
use shiki_syntax::{Diagnostic, Expr, ExprKind, Fallible, Function, Literal, TUPLE};
use std::collections::{HashMap, HashSet};

const OPERATIONS: [&str; 4] = ["Db.query", "Db.execute", "Db.query_in", "Db.execute_in"];

impl Policy {
    /// Check the program's database calls against this policy (ADR 0210).
    pub fn check_databases(&self, checked: &Checked<'_>) -> Fallible<()> {
        match self.check_databases_all(checked).into_iter().next() {
            Some(d) => Err(d),
            None => Ok(()),
        }
    }

    /// Check every database call that `main` may reach against this policy, or
    /// every call of a program without `main` (ADR 0474), returning all
    /// `SHK-I006` diagnostics in source order (used by
    /// `shiki check --all --policy`).
    pub fn check_databases_all(&self, checked: &Checked<'_>) -> Vec<Diagnostic> {
        let mut calls = Vec::new();
        for function in reachable(checked) {
            collect(&function.body, &mut calls);
        }
        calls.sort_by_key(|e| (e.span.file, e.span.start));
        calls.dedup_by_key(|e| e.span);
        let mut errors = Vec::new();
        for call in calls {
            if let Err(d) = self.check_call(checked, call) {
                errors.push(d);
            }
        }
        errors
    }

    fn check_call(&self, checked: &Checked<'_>, call: &Expr) -> Fallible<()> {
        let ExprKind::Call(name, args) = &call.kind else {
            unreachable!("collected call")
        };
        let fail = |span, message: String| Err(Diagnostic::new("SHK-I006", span, message));
        let Some(statement) = literal(&args[1]) else {
            return Ok(());
        };
        let transaction = name.text.ends_with("_in");
        let database = if transaction { None } else { literal(&args[0]) };
        let names = |keys: Vec<&String>| {
            if keys.is_empty() {
                "none".to_string()
            } else {
                keys.iter()
                    .map(|k| k.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        };
        let (database, grant) = match database {
            Some(db) => match self.databases.get(db) {
                Some(grant) => (db, grant),
                None => {
                    return fail(
                        args[0].span,
                        format!(
                            "database '{db}' is not in the policy (it names {})",
                            names(self.databases.keys().collect())
                        ),
                    );
                }
            },
            // The database of a transaction is not known statically: the
            // statement must be approved somewhere, and is checked further
            // when only one database approves it.
            None => {
                let owners: Vec<_> = self
                    .databases
                    .iter()
                    .filter(|(_, g)| g.driver().statements().contains_key(statement))
                    .collect();
                match owners.as_slice() {
                    [] => {
                        return fail(
                            args[1].span,
                            format!(
                                "statement '{statement}' is not approved for any database in the policy"
                            ),
                        );
                    }
                    [(db, grant)] => (db.as_str(), *grant),
                    _ => return Ok(()),
                }
            }
        };
        let statements = grant.driver().statements();
        let Some(sql) = statements.get(statement) else {
            return fail(
                args[1].span,
                format!(
                    "statement '{statement}' is not approved for database '{database}' (it approves {})",
                    names(statements.keys().collect())
                ),
            );
        };
        let described = match grant {
            Grant::Sqlite(config) => match config.describe(sql) {
                Some(Err(e)) => {
                    return fail(
                        args[1].span,
                        format!(
                            "statement '{statement}' of database '{database}' does not prepare: {e}"
                        ),
                    );
                }
                Some(Ok(described)) => Some(described),
                None => None,
            },
            Grant::Postgres(_) => None,
        };
        let expected = match &described {
            Some((count, _)) => Some(*count),
            None => placeholders(sql, matches!(grant, Grant::Postgres(_))),
        };
        let passed = match checked.type_at(args[2].span) {
            Some(Ty::Unit) => Some(0),
            Some(Ty::Named(n, items)) if n == TUPLE => Some(items.len()),
            Some(Ty::Var(_)) | None => None,
            Some(_) => Some(1),
        };
        if let (Some(expected), Some(passed)) = (expected, passed)
            && expected != passed
        {
            return fail(
                args[2].span,
                format!(
                    "statement '{statement}' of database '{database}' takes {expected} parameter{}, but the call passes {passed}",
                    if expected == 1 { "" } else { "s" }
                ),
            );
        }
        let Some((_, columns)) = described else {
            return Ok(());
        };
        let query = name.text.starts_with("Db.query");
        if query && columns.is_empty() {
            return fail(
                name.span,
                format!("statement '{statement}' returns no rows; use Db.execute"),
            );
        }
        if !query && !columns.is_empty() {
            return fail(
                name.span,
                format!("statement '{statement}' returns rows; use Db.query"),
            );
        }
        let Some(Shape::Array(row)) = checked.globals.codecs.get(&name.span) else {
            return Ok(());
        };
        let row = row.resolved();
        let Shape::Record(record, fields, _) = &*row else {
            return Ok(());
        };
        let record = crate::types::display_name(record);
        let mut seen = std::collections::BTreeSet::new();
        for column in &columns {
            if !fields.contains_key(column) {
                return fail(
                    name.span,
                    format!(
                        "column '{column}' of statement '{statement}' is not a field of {record}"
                    ),
                );
            }
            if !seen.insert(column) {
                return fail(
                    name.span,
                    format!("statement '{statement}' returns the column '{column}' twice"),
                );
            }
        }
        if let Some(field) = fields.keys().find(|f| !seen.contains(f)) {
            return fail(
                name.span,
                format!("field '{field}' of {record} has no column in statement '{statement}'"),
            );
        }
        Ok(())
    }
}

/// The functions and methods that `main` may call, or all of them without a
/// `main` (ADR 0474). Whatever is in doubt counts as called: a function by
/// any mention of its name, a method by any member of that name on any type,
/// and an implementation of a standard trait always, since operators and
/// conversions call it without naming it.
fn reachable<'c>(checked: &'c Checked<'_>) -> Vec<&'c Function> {
    let globals = &checked.globals;
    let functions = globals.functions.iter();
    let functions = functions.map(|(name, s)| (name.as_str(), s.function));
    let methods = globals.methods.values().flatten();
    let methods = methods.map(|(name, s)| (name.as_str(), s.function));
    let defaults = checked.inherited().map(|(_, name, f)| (name, f));
    let methods: Vec<(&str, &Function)> = methods.chain(defaults).collect();
    let mut seen = HashSet::new();
    let mut new = |f: &Function| seen.insert(std::ptr::from_ref(f));
    let Some(main) = ["main", "@::main"]
        .iter()
        .find_map(|name| globals.functions.get(*name))
    else {
        let all = functions.chain(methods).map(|(_, f)| f);
        return all.filter(|f| new(f)).collect();
    };
    // `Type@name` is an associated function, `Owner.name` a hook, and
    // `name#Trait` a method of one of several traits. The module before the
    // last `::` contains such characters too: a package's starts with `#`.
    let item = |name: &str| -> (String, bool) {
        let of_trait = name.char_indices().skip(1).find(|(_, c)| *c == '#');
        let name = of_trait.map_or(name, |(at, _)| &name[..at]);
        let item = name.rsplit("::").next().unwrap_or(name);
        let last = item.rsplit(['@', '.']).next().unwrap_or(item);
        (last.to_owned(), of_trait.is_some() || last != item)
    };
    let associated = functions.clone().filter(|(name, _)| item(name).1);
    let mut members: HashMap<String, Vec<&Function>> = HashMap::new();
    for (name, function) in methods.iter().copied().chain(associated) {
        members.entry(item(name).0).or_default().push(function);
    }
    let mut pending = vec![main.function];
    // Only the hooks of standard traits start with `@`. The other ones, of
    // source traits, are called by their name.
    let implicit = |f: &&Function| {
        let hook = checked.hook(f);
        hook.is_some_and(|(_, name, _)| name.starts_with('@'))
    };
    let all = functions.chain(methods).map(|(_, f)| f);
    pending.extend(all.filter(implicit));
    let mut found = Vec::new();
    while let Some(function) = pending.pop() {
        if !new(function) {
            continue;
        }
        found.push(function);
        let mut bodies = vec![&function.body];
        while let Some(body) = bodies.pop() {
            body.any(&mut |e| {
                // What the checker made of the use of a standard trait, a
                // default field or an associated function.
                bodies.extend(checked.rewrite(e));
                let (name, method) = match &e.kind {
                    ExprKind::Call(name, _) => (&name.name.text, false),
                    ExprKind::Var(name) => (&name.text, false),
                    ExprKind::Method(_, name, _) | ExprKind::Field(_, name) => (&name.text, true),
                    _ => return false,
                };
                // Both lookups always happen: a function never hides a
                // method of the same name.
                pending.extend(globals.functions.get(name).map(|s| s.function));
                let (last, member) = item(name);
                if method || member {
                    pending.extend(members.get(&last).into_iter().flatten());
                }
                false
            });
        }
    }
    found
}

/// The `Db.*` calls under `e`. The operations inside `Db.handle` reach the
/// handler, not the policy.
fn collect<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    if let ExprKind::Call(name, args) = &e.kind {
        if OPERATIONS.contains(&name.text.as_str()) && args.len() == 3 {
            out.push(e);
        }
        if name.text == "Db.handle" {
            args.iter().skip(1).for_each(|a| collect(a, out));
            return;
        }
    }
    for child in crate::check::expr_children(e) {
        collect(child, out);
    }
}

fn literal(e: &Expr) -> Option<&str> {
    match &e.kind {
        ExprKind::Lit(Literal::String(s)) => Some(s),
        _ => None,
    }
}

/// The positional parameters a statement takes, read from its text:
/// PostgreSQL's highest `$N`, or SQLite's `?` and `?N`. Quoted text and
/// comments are skipped. `None` when the text is not understood.
fn placeholders(sql: &str, postgres: bool) -> Option<usize> {
    let bytes = sql.as_bytes();
    let (mut i, mut count) = (0, 0usize);
    let number = |mut j: usize| {
        let start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        (sql[start..j].parse::<usize>().ok(), j)
    };
    while i < bytes.len() {
        match bytes[i] {
            quote @ (b'\'' | b'"' | b'`') => {
                i += 1;
                while i < bytes.len() && bytes[i] != quote {
                    i += 1;
                }
                i += 1;
            }
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let end = sql[i + 2..].find("*/")?;
                i += end + 4;
            }
            b'$' if postgres => match number(i + 1) {
                (Some(n), j) => {
                    count = count.max(n);
                    i = j;
                }
                // Dollar-quoted text is not read.
                (None, _) if bytes.get(i + 1).is_some_and(|b| !b.is_ascii_digit()) => {
                    return None;
                }
                _ => i += 1,
            },
            b'?' if !postgres => match number(i + 1) {
                (Some(n), j) => {
                    count = count.max(n);
                    i = j;
                }
                (None, j) => {
                    count += 1;
                    i = j;
                }
            },
            _ => i += 1,
        }
    }
    Some(count)
}

#[test]
fn placeholders_skip_text_and_comments() {
    assert_eq!(
        placeholders("SELECT ? , '?' -- ?\n, ?2 /* ? */", false),
        Some(2)
    );
    assert_eq!(placeholders("SELECT ?, ?", false), Some(2));
    assert_eq!(placeholders("SELECT $2, '$3', $1", true), Some(2));
    assert_eq!(placeholders("SELECT $$x$$", true), None);
    assert_eq!(placeholders("SELECT 1", true), Some(0));
}
