//! `Db` (ADR 0102) with the drivers of the interpreter. A call runs on the
//! thread of its task. SQLite works there; a PostgreSQL call waits for its
//! server there while another thread runs the other tasks.
#[path = "../../../shiki-interpreter/src/host/db/auth.rs"]
mod auth;
#[path = "../../../shiki-interpreter/src/host/db/common.rs"]
mod common;
#[path = "../../../shiki-interpreter/src/host/db/postgres.rs"]
mod postgres;
#[path = "../../../shiki-interpreter/src/host/db/sqlite.rs"]
#[allow(dead_code)]
mod sqlite;

use super::{Bound, Control, Deadline, LIMIT, Result};
use crate::{
    op::{Args, Cell as Wire, Reply as Answer, Text, Work, document, entries},
    rows::Rows,
    sql::{Field, Schema, character},
};
use common::*;
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Mutex, MutexGuard, OnceLock, TryLockError},
    time::{Duration, Instant},
};

#[derive(serde::Deserialize)]
#[serde(tag = "driver", rename_all = "lowercase")]
enum Grant {
    Sqlite(sqlite::Config),
    Postgres(Box<postgres::Config>),
}

impl Grant {
    fn driver(&self) -> &dyn Driver {
        match self {
            Self::Sqlite(c) => c,
            Self::Postgres(c) => &**c,
        }
    }
    fn resolve(&mut self, base: &Path) -> Result<()> {
        match self {
            Self::Sqlite(c) => c.resolve(base)?,
            Self::Postgres(c) => c.resolve(base)?,
        }
        let mut statements = self.driver().statements().values();
        statements.try_for_each(|sql| approved(sql))
    }
}

#[derive(Default, serde::Deserialize)]
#[serde(default)]
struct Policy {
    databases: BTreeMap<String, Grant>,
    timeout_ms: Bound<10_000, 600_000>,
}
static POLICY: OnceLock<Policy> = OnceLock::new();

fn driver(op: &str, database: &str) -> Result<&'static dyn Driver> {
    let grant = POLICY.get_or_init(Policy::default).databases.get(database);
    Ok(grant
        .ok_or_else(|| format!("permission denied: {op}"))?
        .driver())
}

fn statement(op: &str, driver: &'static dyn Driver, name: &str) -> Result<&'static str> {
    let sql = driver.statements().get(name);
    let sql = sql.ok_or_else(|| format!("permission denied: {op}"))?;
    approved(sql)?;
    Ok(sql)
}

fn control(args: &Args<'_>) -> Control {
    let mut control = Control::new(args);
    let limit = POLICY.get_or_init(Policy::default).timeout_ms.0 as u64;
    let end = Instant::now() + Duration::from_millis(limit);
    control.deadlines.push(Deadline::new(end));
    control
}

fn params(args: &Args<'_>, at: usize) -> Result<Vec<Param>> {
    let cells = args.cells(at)?;
    if cells.len() > MAX_PARAMS {
        return Err("limit: too many SQL parameters".into());
    }
    let mut budget = LIMIT;
    cells
        .iter()
        .map(|cell| {
            let size = match cell.kind {
                Wire::NULL => return Ok(Param::Null),
                Wire::TEXT | Wire::BYTES => cell.text.len as usize,
                _ => 8,
            };
            let rest = budget.checked_sub(size);
            budget = rest.ok_or("limit: SQL parameters exceed 64 KiB")?;
            Ok(match cell.kind {
                Wire::INT => Param::Int(cell.number),
                Wire::BOOL => Param::Bool(cell.number != 0),
                Wire::REAL if cell.real.is_finite() => Param::Real(cell.real),
                Wire::TEXT => Param::Text(std::str::from_utf8(args.text_of(cell)?)?.to_owned()),
                Wire::BYTES => Param::Bytes(args.text_of(cell)?.to_vec()),
                Wire::TIME => Param::Time(cell.number),
                _ => return Err("invalid SQL parameter, expected a finite value".into()),
            })
        })
        .collect()
}

fn decode_cell(field: &Field, cell: &Cell, rows: &mut Rows) -> Result<Wire> {
    let mismatch = || -> super::Error { "invalid SQL column type or value".into() };
    let int = |n| Rows::cell(Wire::INT, n, 0.0);
    Ok(match (field.kind, cell) {
        (_, Cell::Null) if field.nullable => Rows::cell(Wire::NULL, 0, 0.0),
        (_, Cell::Null) => return Err("unexpected NULL".into()),
        (b'i', Cell::Int(n)) => int(*n),
        (b'i', Cell::Raw(s)) => int(s.parse().map_err(|_| mismatch())?),
        (b'f', Cell::Real(f)) if f.is_finite() => Rows::cell(Wire::REAL, 0, *f),
        (b'f', Cell::Raw(s)) => match s.parse::<f64>() {
            Ok(f) if f.is_finite() => Rows::cell(Wire::REAL, 0, f),
            _ => return Err(mismatch()),
        },
        (b'b', Cell::Bool(b)) => Rows::cell(Wire::BOOL, i64::from(*b), 0.0),
        (b'b', Cell::Int(n @ (0 | 1))) => Rows::cell(Wire::BOOL, *n, 0.0),
        (b'b', Cell::Raw(s)) => match s.as_str() {
            "t" | "true" => Rows::cell(Wire::BOOL, 1, 0.0),
            "f" | "false" => Rows::cell(Wire::BOOL, 0, 0.0),
            _ => return Err(mismatch()),
        },
        (b's', Cell::Text(s) | Cell::Raw(s)) => rows.text(Wire::TEXT, s.as_bytes()),
        (b'c', Cell::Text(s) | Cell::Raw(s)) => character(s).ok_or("expected one character")?,
        (b'y', Cell::Bytes(b)) => rows.text(Wire::BYTES, b),
        (b'y', Cell::Raw(s)) => rows.text(Wire::BYTES, &bytea(s)?),
        (b't', Cell::Time(ms) | Cell::Int(ms)) => Rows::cell(Wire::TIME, *ms, 0.0),
        (b't', Cell::Text(s) | Cell::Raw(s)) => Rows::cell(Wire::TIME, parse_time(s)?, 0.0),
        _ => return Err(mismatch()),
    })
}

fn decode(reply: &Reply, schema: &Schema) -> Result<Answer> {
    let columns = schema.columns(reply.columns.iter().map(String::as_str), |what, name| {
        format!("decode: {what} column {name}")
            .trim_end()
            .to_owned()
    })?;
    let mut rows = Rows::default();
    let mut line = vec![Rows::cell(Wire::NULL, 0, 0.0); columns.len()];
    for cells in &reply.rows {
        if cells.len() != reply.columns.len() {
            return Err("decode: row width mismatch".into());
        }
        for &i in &schema.order {
            let field = &schema.fields[i];
            line[i] = decode_cell(field, &cells[columns[i]], &mut rows)
                .map_err(|e| format!("decode: column {}: {e}", field.name))?;
        }
        rows.push(line.iter().copied());
    }
    Ok(rows.seal())
}

/// Run an approved statement with `run`. A query has a schema argument.
fn answer(args: &Args<'_>, run: impl FnOnce(Kind) -> Result<Reply>) -> Result<Answer> {
    if !args.has(3) {
        return Ok(Answer::number(i64::try_from(run(Kind::Execute)?.affected)?));
    }
    let schema = Schema::parse(args.text(3)?)?;
    decode(&run(Kind::Query)?, &schema)
}

fn once(args: &Args<'_>, op: &str) -> Result<Work> {
    let driver = driver(op, args.text(0)?)?;
    let sql = statement(op, driver, args.text(1)?)?;
    let params = params(args, 2)?;
    let control = control(args);
    answer(args, |kind| driver.once(&control, sql, &params, kind)).map(Work::Ready)
}

/// A `DbTransaction` handle. Dropping a live one rolls it back.
struct Transaction {
    driver: &'static dyn Driver,
    state: Mutex<State>,
}

impl Transaction {
    /// One statement at a time. Waiting here for another task would hold the
    /// thread and ignore a cancellation.
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        match self.state.try_lock() {
            Ok(state) => Ok(state),
            Err(TryLockError::Poisoned(state)) => Ok(state.into_inner()),
            Err(TryLockError::WouldBlock) => Err("transaction busy".into()),
        }
    }
}

enum State {
    Live(Box<dyn Session>),
    Failed,
    Done,
}

fn closed(state: &State) -> super::Error {
    match state {
        State::Failed => "transaction: aborted by an earlier error".into(),
        _ => "transaction: already finished".into(),
    }
}

fn begin(args: &Args<'_>) -> Result<Work> {
    let driver = driver("Db.begin", args.text(0)?)?;
    let session = driver.open(&control(args), true)?;
    Ok(Work::Ready(Answer::handle(Transaction {
        driver,
        state: Mutex::new(State::Live(session)),
    })))
}

fn inside(args: &Args<'_>, op: &str) -> Result<Work> {
    let transaction = args.resource::<Transaction>(0)?;
    let mut state = transaction.lock()?;
    let State::Live(session) = &mut *state else {
        return Err(closed(&state));
    };
    let driver = transaction.driver;
    let sql = statement(op, driver, args.text(1)?)?;
    let control = control(args);
    let result = params(args, 2).and_then(|p| {
        answer(args, |kind| {
            session.run(&control, sql, &p, kind, driver.limits())
        })
    });
    if result.is_err() {
        // All or nothing: one failed statement ends the transaction. Roll
        // back now so a pooled connection can be reused.
        let _ = session.finish(&control, false);
        *state = State::Failed;
    }
    result.map(Work::Ready)
}

fn finish(args: &Args<'_>, commit: bool) -> Result<Work> {
    let transaction = args.resource::<Transaction>(0)?;
    let mut state = transaction.lock()?;
    let State::Live(session) = &mut *state else {
        return Err(closed(&state));
    };
    let result = session.finish(&control(args), commit);
    *state = State::Done;
    result.map(|()| Work::Ready(Answer::unit()))
}

entries! {
    shiki_host_v2_db_query => |args| once(args, "Db.query");
    shiki_host_v2_db_execute => |args| once(args, "Db.execute");
    shiki_host_v2_db_begin => begin;
    shiki_host_v2_db_query_in => |args| inside(args, "Db.query_in");
    shiki_host_v2_db_execute_in => |args| inside(args, "Db.execute_in");
    shiki_host_v2_db_commit => |args| finish(args, true);
    shiki_host_v2_db_rollback => |args| finish(args, false);
}

/// # Safety
/// Both texts are readable until the call returns. `error` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shiki_host_v2_db_policy(json: Text, base: Text, error: *mut Text) -> u32 {
    // SAFETY: by this function's contract.
    unsafe {
        document(json, base, error, |mut policy: Policy, base| {
            let mut grants = policy.databases.values_mut();
            grants.try_for_each(|g| g.resolve(base))?;
            POLICY.set(policy).map_err(|_| "policy already set".into())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ADR 0474: a program has no packages, so a policy that still names
    /// libraries grants nothing.
    #[test]
    fn a_policy_that_names_libraries_is_refused() {
        for driver in [
            r#""driver":"sqlite","path":"unused.db""#,
            r#""driver":"postgres","address":"127.0.0.1:1","user":"u","database":"d","auth":["trust"]"#,
        ] {
            let grant = |from: &str| {
                let json = format!(r#"{{{driver},"statements":{{"a":"SELECT 1"}}{from}}}"#);
                let mut grant: Grant = serde_json::from_str(&json).unwrap();
                grant.resolve(Path::new(".")).map_err(|e| e.to_string())
            };
            assert_eq!(grant(""), Ok(()));
            assert_eq!(grant(r#","statements_from":[]"#), Ok(()));
            let error = grant(r#","statements_from":["tehai"]"#).unwrap_err();
            assert!(error.contains("'shiki policy bundle'"), "{error}");
        }
    }

    #[test]
    fn a_transaction_in_use_is_busy() {
        let json = r#"{"driver":"sqlite","path":"unused.db","statements":{}}"#;
        let grant: &'static Grant = Box::leak(Box::new(serde_json::from_str(json).unwrap()));
        let transaction = Transaction {
            driver: grant.driver(),
            state: Mutex::new(State::Done),
        };
        let used = transaction.lock().unwrap();
        let other = transaction.lock().map(drop).map_err(|e| e.to_string());
        assert_eq!(other, Err("transaction busy".into()));
        drop(used);
        assert!(transaction.lock().is_ok());
    }
}
