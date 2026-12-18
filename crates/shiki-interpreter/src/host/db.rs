//! Driver-agnostic database access (ADR 0102). The policy names each
//! database, its driver and every statement a program may run. Guests pass
//! a database name, a statement name and typed positional values. No SQL,
//! address, path or credential ever comes from the guest, on any driver.
//!
//! Each driver implements [`Driver`] and [`Session`]: SQLite files
//! ([`sqlite`]), PostgreSQL servers over the v3 wire protocol
//! ([`postgres`]) and, in the evaluator, the `Db.handle` mock that answers
//! with the same text cells a PostgreSQL server sends.
mod auth;
mod postgres;
mod sqlite;
mod statics;

use super::{Control, LIMIT, Result, Shape, Value, string, sync::handle, text};
use serde::Deserialize;
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex, OnceLock},
};

pub(crate) use crate::schema::TIMESTAMP;
/// At most this many positional parameters per statement.
const MAX_PARAMS: usize = 256;

/// One entry of the policy's `databases` map.
#[derive(Deserialize)]
#[serde(tag = "driver", rename_all = "lowercase")]
pub(super) enum Grant {
    Sqlite(sqlite::Config),
    Postgres(postgres::Config),
}

impl Grant {
    pub(super) fn resolve(&mut self, base: &Path) -> Result<()> {
        match self {
            Self::Sqlite(c) => c.resolve(base)?,
            Self::Postgres(c) => c.resolve(base)?,
        }
        for sql in self.driver().statements().values() {
            approved(sql)?;
        }
        Ok(())
    }

    fn driver(&self) -> &dyn Driver {
        match self {
            Self::Sqlite(c) => c,
            Self::Postgres(c) => c,
        }
    }
}

/// Bounds shared by every driver: result rows and their aggregate size.
#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub rows: usize,
    pub bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            rows: 1000,
            bytes: LIMIT,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Kind {
    /// A statement that returns rows (`Db.query`).
    Query,
    /// A statement without a result set (`Db.execute`).
    Execute,
}

/// A typed positional parameter.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Param {
    Null,
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    /// Milliseconds since the Unix epoch, UTC.
    Time(i64),
}

/// One result cell. `Raw` is untyped text (PostgreSQL text format) that the
/// declared field type parses; the other variants come from typed columns.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Cell {
    Null,
    Int(i64),
    Real(f64),
    Bool(bool),
    Text(String),
    Bytes(Vec<u8>),
    Time(i64),
    Raw(String),
}

impl Cell {
    fn size(&self) -> usize {
        match self {
            Self::Text(s) | Self::Raw(s) => s.len(),
            Self::Bytes(b) => b.len(),
            _ => 8,
        }
    }
}

#[derive(Default, Debug)]
pub(super) struct Reply {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Cell>>,
    pub affected: u64,
}

impl Reply {
    /// Enforce the row and aggregate size bounds while a driver collects rows.
    pub(super) fn push(&mut self, row: Vec<Cell>, limits: Limits, used: &mut usize) -> Result<()> {
        if self.rows.len() >= limits.rows {
            return Err(format!("limit: more than {} rows", limits.rows).into());
        }
        *used = row
            .iter()
            .zip(&self.columns)
            .try_fold(*used, |n, (c, k)| n.checked_add(c.size() + k.len()))
            .filter(|n| *n <= limits.bytes)
            .ok_or_else(|| format!("limit: result exceeds {} bytes", limits.bytes))?;
        self.rows.push(row);
        Ok(())
    }
}

/// The common driver interface. A driver opens sessions; a session runs
/// approved statements and, when opened for a transaction, ends it.
pub(super) trait Driver: Send + Sync {
    fn statements(&self) -> &BTreeMap<String, String>;
    fn limits(&self) -> Limits;
    /// Open a session. With `transaction`, the session has begun a
    /// transaction that only [`Session::finish`] or dropping ends.
    fn open(&self, ctrl: &Control, transaction: bool) -> Result<Box<dyn Session>>;
}

pub(super) trait Session: Send {
    fn run(
        &mut self,
        ctrl: &Control,
        sql: &str,
        params: &[Param],
        kind: Kind,
        limits: Limits,
    ) -> Result<Reply>;
    /// Commit or roll back. Dropping an unfinished session rolls back.
    fn finish(&mut self, ctrl: &Control, commit: bool) -> Result<()>;
}

/// Statements the runtime itself issues are never accepted from a policy,
/// and a policy statement must start with a data-manipulation keyword. The
/// SQLite authorizer and PostgreSQL's single-statement extended protocol
/// enforce the rest.
pub(super) fn approved(sql: &str) -> Result<()> {
    let invalid = || -> super::Error { "invalid statement in the database policy".into() };
    if sql.is_empty() || sql.len() > LIMIT || sql.contains('\0') {
        return Err(invalid());
    }
    let mut rest = sql;
    loop {
        rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix("--") {
            rest = after.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(after) = rest.strip_prefix("/*") {
            // PostgreSQL block comments nest: `/* /* */ SELECT */` is all comment.
            let mut depth = 1;
            let mut tail = after;
            while depth > 0 {
                let open = tail.find("/*");
                let close = tail.find("*/").ok_or_else(invalid)?;
                match open {
                    Some(i) if i < close => {
                        depth += 1;
                        tail = &tail[i + 2..];
                    }
                    _ => {
                        depth -= 1;
                        tail = &tail[close + 2..];
                    }
                }
            }
            rest = tail;
        } else {
            break;
        }
    }
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
        .unwrap_or(rest.len());
    let keyword = rest[..end].to_ascii_uppercase();
    match keyword.as_str() {
        "SELECT" | "WITH" | "VALUES" | "TABLE" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" => Ok(()),
        _ => Err(invalid()),
    }
}

/// Typed positional values: `()` binds none, a tuple binds each item and
/// any other value binds itself. `None` binds SQL NULL.
pub(super) fn params(input: &Value) -> Result<Vec<Param>> {
    let values = match input {
        Value::Lit(Literal::Unit) => &[][..],
        Value::Variant(tag, items, _) if tag == TUPLE => items.as_ref(),
        _ => std::slice::from_ref(input),
    };
    if values.len() > MAX_PARAMS {
        return Err("limit: too many SQL parameters".into());
    }
    let mut remaining = LIMIT;
    values
        .iter()
        .map(|v| {
            let v = match v {
                Value::Variant(tag, _, _) if tag == "None" => return Ok(Param::Null),
                Value::Variant(tag, items, _) if tag == "Some" => &items[0],
                _ => v,
            };
            let param = match v {
                Value::Lit(Literal::Int(i)) => Param::Int(*i),
                Value::Lit(Literal::Bool(b)) => Param::Bool(*b),
                Value::Lit(Literal::Float(f)) if f.is_finite() => Param::Real(*f),
                Value::Lit(Literal::String(s)) => Param::Text(s.as_str().to_owned()),
                Value::Array(..) => Param::Bytes(crate::standard::bytes(v)?),
                Value::Record(name, fields, _) if name == TIMESTAMP => {
                    Param::Time(fields["millis"].integer())
                }
                _ => return Err("invalid SQL parameter, expected a finite value".into()),
            };
            let size = match &param {
                Param::Text(s) => s.len(),
                Param::Bytes(b) => b.len(),
                _ => 8,
            };
            remaining = remaining
                .checked_sub(size)
                .ok_or("limit: SQL parameters exceed 64 KiB")?;
            Ok(param)
        })
        .collect()
}

/// The PostgreSQL text format of a parameter, also handed to `Db.handle`.
pub(super) fn param_text(param: &Param) -> Result<Option<String>> {
    Ok(Some(match param {
        Param::Null => return Ok(None),
        Param::Int(n) => n.to_string(),
        Param::Real(f) => format!("{f:?}"),
        Param::Bool(b) => if *b { "t" } else { "f" }.into(),
        Param::Text(s) => s.clone(),
        Param::Bytes(b) => format!("\\x{}", hex::encode(b)),
        Param::Time(ms) => format_time(*ms)?,
    }))
}

/// RFC 3339 in UTC with millisecond precision, e.g. `2024-01-02T03:04:05.678Z`.
pub(super) fn format_time(millis: i64) -> Result<String> {
    let ts = jiff::Timestamp::from_millisecond(millis).map_err(|_| "timestamp out of range")?;
    Ok(format!(
        "{}.{:03}Z",
        ts.strftime("%Y-%m-%dT%H:%M:%S"),
        millis.rem_euclid(1000)
    ))
}

/// Parse an instant: RFC 3339 / ISO 8601 with `T` or a space and an offset
/// such as `Z`, `+00` or `+09:00` (PostgreSQL `timestamptz`), or a local
/// date-time without offset (PostgreSQL `timestamp`), taken as UTC.
/// Sub-millisecond digits are floored.
pub(super) fn parse_time(text: &str) -> Result<i64> {
    let invalid = || -> super::Error { "invalid timestamp".into() };
    if text.len() > 64 {
        return Err(invalid());
    }
    let ts = match text.parse::<jiff::Timestamp>() {
        Ok(ts) => ts,
        Err(_) => {
            let local: jiff::civil::DateTime = text.parse().map_err(|_| invalid())?;
            jiff::tz::TimeZone::UTC
                .to_ambiguous_timestamp(local)
                .unambiguous()
                .map_err(|_| invalid())?
        }
    };
    i64::try_from(ts.as_nanosecond().div_euclid(1_000_000)).map_err(|_| invalid())
}

fn bytea(text: &str) -> Result<Vec<u8>> {
    let hex = text
        .strip_prefix("\\x")
        .ok_or("expected bytea hex format")?;
    Ok(hex::decode(hex).map_err(|_| "invalid bytea hex")?)
}

fn timestamp(millis: i64) -> Result<Value> {
    let fields = BTreeMap::from([("millis".to_owned(), super::int(millis))]);
    Ok(Value::record(TIMESTAMP, fields, Span::default()).map_err(|e| e.message)?)
}

fn variant(tag: &str, items: Vec<Value>) -> Result<Value> {
    Ok(Value::variant(tag, items, Span::default()).map_err(|e| e.message)?)
}

/// Decode one cell into the declared field type.
fn decode_cell(shape: &Shape, cell: &Cell) -> Result<Value> {
    if let Shape::Maybe(inner) = shape {
        return match cell {
            Cell::Null => variant("None", vec![]),
            cell => variant("Some", vec![decode_cell(inner, cell)?]),
        };
    }
    let mismatch = || -> super::Error { "invalid SQL column type or value".into() };
    Ok(match (shape, cell) {
        (_, Cell::Null) => return Err("unexpected NULL".into()),
        (Shape::Int, Cell::Int(n)) => super::int(*n),
        (Shape::Int, Cell::Raw(s)) => super::int(s.parse().map_err(|_| mismatch())?),
        (Shape::Float, Cell::Real(f)) if f.is_finite() => Value::Lit(Literal::Float(*f)),
        (Shape::Float, Cell::Raw(s)) => match s.parse::<f64>() {
            Ok(f) if f.is_finite() => Value::Lit(Literal::Float(f)),
            _ => return Err(mismatch()),
        },
        (Shape::Bool, Cell::Bool(b)) => Value::Lit(Literal::Bool(*b)),
        (Shape::Bool, Cell::Int(n @ (0 | 1))) => Value::Lit(Literal::Bool(*n == 1)),
        (Shape::Bool, Cell::Raw(s)) => Value::Lit(Literal::Bool(match s.as_str() {
            "t" | "true" => true,
            "f" | "false" => false,
            _ => return Err(mismatch()),
        })),
        (Shape::Text, Cell::Text(s) | Cell::Raw(s)) => string(s.clone()),
        (Shape::Char, Cell::Text(s) | Cell::Raw(s)) => {
            let mut chars = s.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Value::Lit(Literal::Char(c)),
                _ => return Err("expected one character".into()),
            }
        }
        (Shape::Array(item), Cell::Bytes(b)) if matches!(**item, Shape::Int) => {
            crate::standard::array_slice(b)?
        }
        (Shape::Array(item), Cell::Raw(s)) if matches!(**item, Shape::Int) => {
            crate::standard::array_slice(&bytea(s)?)?
        }
        (Shape::Record(name, _, _), cell) if name == TIMESTAMP => timestamp(match cell {
            Cell::Time(ms) | Cell::Int(ms) => *ms,
            Cell::Text(s) | Cell::Raw(s) => parse_time(s)?,
            _ => return Err(mismatch()),
        })?,
        _ => return Err(mismatch()),
    })
}

/// Map columns to the fields of the declared row record by name. Every
/// field needs exactly one column, even for an empty result.
pub(super) fn decode(reply: &Reply, shape: &Shape) -> Result<Value> {
    let Shape::Array(row) = shape else {
        unreachable!("checked table")
    };
    let Shape::Record(name, fields, _) = row.as_ref() else {
        unreachable!("checked row")
    };
    let mut indices = BTreeMap::new();
    for (i, column) in reply.columns.iter().enumerate() {
        let (key, ty) = fields
            .get_key_value(column)
            .ok_or_else(|| format!("decode: unknown column {column}"))?;
        if indices.insert(key, (i, ty)).is_some() {
            return Err(format!("decode: duplicate column {column}").into());
        }
    }
    if indices.len() != fields.len() {
        return Err("decode: missing column".into());
    }
    let mut values = Vec::with_capacity(reply.rows.len());
    for cells in &reply.rows {
        if cells.len() != reply.columns.len() {
            return Err("decode: row width mismatch".into());
        }
        let mut data = BTreeMap::new();
        for (&key, &(i, ty)) in &indices {
            let value =
                decode_cell(ty, &cells[i]).map_err(|e| format!("decode: column {key}: {e}"))?;
            data.insert(key.clone(), value);
        }
        values.push(Value::record(name, data, Span::default()).map_err(|e| e.message)?);
    }
    super::web::list(values)
}

/// A `DbTransaction` handle. Dropping a live one rolls it back: SQLite
/// closes the connection, PostgreSQL discards its pooled connection.
pub(crate) struct Transaction {
    database: String,
    state: Mutex<State>,
}

enum State {
    Live(Box<dyn Session>),
    /// Created by `Db.begin` inside `Db.handle`.
    Mock,
    Failed,
    Done,
}

impl Transaction {
    fn value(database: &str, state: State) -> Value {
        Value::Handle(
            "DbTransaction",
            Arc::new(Self {
                database: database.to_owned(),
                state: Mutex::new(state),
            }),
        )
    }
}

fn lock(tx: &Transaction) -> std::sync::MutexGuard<'_, State> {
    tx.state.lock().unwrap_or_else(|e| e.into_inner())
}

fn closed(state: &State) -> super::Error {
    match state {
        State::Failed => "transaction: aborted by an earlier error".into(),
        State::Done => "transaction: already finished".into(),
        _ => "transaction: mock transaction outside Db.handle".into(),
    }
}

static RUNTIME: OnceLock<std::io::Result<tokio::runtime::Runtime>> = OnceLock::new();

/// Pooled PostgreSQL connections outlive a host call, so they belong to
/// one long-lived runtime rather than the per-call runtime.
pub(super) fn block_on<T>(
    ctrl: &Control,
    work: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let runtime = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("shiki-db")
                .enable_all()
                .build()
        })
        .as_ref()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        tokio::select! {
            biased;
            _ = ctrl.interrupt() => Err("timeout: database operation timed out or was cancelled".into()),
            result = work => result,
        }
    })
}

impl super::Policy {
    fn statement<'a>(
        &'a self,
        op: &str,
        database: &str,
        name: &str,
    ) -> Result<(&'a dyn Driver, &'a str)> {
        let denied = || -> super::Error { format!("permission denied: {op}").into() };
        let driver = self.databases.get(database).ok_or_else(denied)?.driver();
        let sql = driver.statements().get(name).ok_or_else(denied)?;
        approved(sql)?;
        Ok((driver, sql))
    }

    pub(super) fn database_op(
        &self,
        ctrl: &Control,
        op: &str,
        a: &[Value],
        schema: Option<&Shape>,
    ) -> Result<Value> {
        let kind = if op.starts_with("Db.query") {
            Kind::Query
        } else {
            Kind::Execute
        };
        let reply = |reply: Reply| match kind {
            Kind::Query => decode(&reply, schema.expect("checked query rows")),
            Kind::Execute => Ok(super::int(i64::try_from(reply.affected)?)),
        };
        match op {
            "Db.query" | "Db.execute" => {
                let (driver, sql) = self.statement(op, text(&a[0]), text(&a[1]))?;
                let params = params(&a[2])?;
                let mut session = driver.open(ctrl, false)?;
                reply(session.run(ctrl, sql, &params, kind, driver.limits())?)
            }
            "Db.begin" => {
                let database = text(&a[0]);
                let denied = || -> super::Error { format!("permission denied: {op}").into() };
                let driver = self.databases.get(database).ok_or_else(denied)?.driver();
                Ok(Transaction::value(
                    database,
                    State::Live(driver.open(ctrl, true)?),
                ))
            }
            "Db.query_in" | "Db.execute_in" => {
                let tx = handle::<Transaction>(&a[0]);
                let mut state = lock(&tx);
                let State::Live(session) = &mut *state else {
                    return Err(closed(&state));
                };
                let (driver, sql) = self.statement(op, &tx.database, text(&a[1]))?;
                let result = params(&a[2])
                    .and_then(|p| session.run(ctrl, sql, &p, kind, driver.limits()))
                    .and_then(reply);
                if result.is_err() {
                    // All or nothing: one failed statement ends the transaction.
                    // Roll back now so a pooled connection can be reused.
                    let _ = session.finish(ctrl, false);
                    *state = State::Failed;
                }
                result
            }
            "Db.commit" | "Db.rollback" => {
                let tx = handle::<Transaction>(&a[0]);
                let mut state = lock(&tx);
                let State::Live(session) = &mut *state else {
                    return Err(closed(&state));
                };
                let result = session.finish(ctrl, op == "Db.commit");
                *state = State::Done;
                result.map(|()| Value::Lit(Literal::Unit))
            }
            _ => unreachable!("checked database operation"),
        }
    }
}

/// What the evaluator does with a `Db.*` call inside `Db.handle`.
pub(crate) enum Mock {
    /// Call the handler with (operation, database, statement, parameters).
    Handler(Vec<Value>),
    Fail(String),
}

pub(crate) fn mock_request(op: &str, a: &[Value]) -> Mock {
    let request = || -> Result<Vec<Value>> {
        let (operation, database, statement, values) = match op {
            "Db.query" | "Db.execute" => (
                &op[3..],
                text(&a[0]).to_owned(),
                text(&a[1]).to_owned(),
                Some(&a[2]),
            ),
            "Db.begin" => ("begin", text(&a[0]).to_owned(), String::new(), None),
            _ => {
                let tx = handle::<Transaction>(&a[0]);
                let state = lock(&tx);
                if !matches!(*state, State::Mock) {
                    return Err(closed(&state));
                }
                match op {
                    "Db.query_in" | "Db.execute_in" => (
                        &op[3..op.len() - 3],
                        tx.database.clone(),
                        text(&a[1]).to_owned(),
                        Some(&a[2]),
                    ),
                    _ => (&op[3..], tx.database.clone(), String::new(), None),
                }
            }
        };
        let mut cells = Vec::new();
        for param in values.map(params).transpose()?.unwrap_or_default() {
            cells.push(match param_text(&param)? {
                Some(s) => variant("Some", vec![string(s)])?,
                None => variant("None", vec![])?,
            });
        }
        Ok(vec![
            string(operation.to_owned()),
            string(database),
            string(statement),
            super::web::list(cells)?,
        ])
    };
    // `Db.handle` discharges the `Database` effect, so a live handle passed
    // in must not reach its real driver from inside it.
    let live = matches!(
        op,
        "Db.query_in" | "Db.execute_in" | "Db.commit" | "Db.rollback"
    ) && matches!(*lock(&handle::<Transaction>(&a[0])), State::Live(_));
    if live {
        return Mock::Fail(
            "transaction: a live transaction cannot be used inside Db.handle".into(),
        );
    }
    match request() {
        Ok(args) => Mock::Handler(args),
        Err(e) => Mock::Fail(e.to_string()),
    }
}

/// Turn the handler's `Result[(Int, Array[String], Array[Array[Option[String]]]), String]`
/// into the operation's own result, decoding rows like a PostgreSQL reply.
pub(crate) fn mock_reply(
    op: &str,
    a: &[Value],
    reply: std::result::Result<&Value, String>,
    schema: Option<&Shape>,
) -> std::result::Result<Value, String> {
    let fail = |a: &[Value]| {
        if matches!(
            op,
            "Db.query_in" | "Db.execute_in" | "Db.commit" | "Db.rollback"
        ) {
            let tx = handle::<Transaction>(&a[0]);
            *lock(&tx) = if op.ends_with("_in") {
                State::Failed
            } else {
                State::Done
            };
        }
    };
    let reply = match reply {
        Ok(reply) => reply,
        Err(e) => {
            fail(a);
            return Err(e);
        }
    };
    let result = (|| -> Result<Value> {
        let Value::Variant(_, parts, _) = reply else {
            unreachable!("checked mock reply")
        };
        match op {
            "Db.begin" => Ok(Transaction::value(text(&a[0]), State::Mock)),
            "Db.commit" | "Db.rollback" => {
                *lock(&handle::<Transaction>(&a[0])) = State::Done;
                Ok(Value::Lit(Literal::Unit))
            }
            "Db.execute" | "Db.execute_in" => {
                let n = parts[0].integer();
                if n < 0 {
                    return Err("decode: negative affected row count".into());
                }
                Ok(super::int(n))
            }
            _ => {
                let mut out = Reply {
                    columns: super::array(&parts[1])
                        .iter()
                        .map(|c| text(c).to_owned())
                        .collect(),
                    ..Reply::default()
                };
                let mut used = 0;
                for row in super::array(&parts[2]) {
                    let cells = super::array(row)
                        .iter()
                        .map(|cell| match cell {
                            Value::Variant(tag, items, _) if tag == "Some" => {
                                Cell::Raw(text(&items[0]).to_owned())
                            }
                            _ => Cell::Null,
                        })
                        .collect();
                    out.push(cells, Limits::default(), &mut used)?;
                }
                decode(&out, schema.expect("checked query rows"))
            }
        }
    })();
    result.map_err(|e| {
        fail(a);
        e.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_data_statements_are_approved() {
        for sql in [
            "SELECT 1",
            "  -- note\n with x AS (SELECT 1) SELECT * FROM x",
            "/* c */ insert into t VALUES ($1)",
            "UPDATE t SET n = 1",
            "DELETE FROM t",
            "/* outer /* inner */ still a comment */ SELECT 1",
            "SELECT*FROM t",
        ] {
            approved(sql).unwrap();
        }
        for sql in [
            "",
            "BEGIN",
            "commit",
            "ROLLBACK",
            "SET ROLE admin",
            "COPY t FROM PROGRAM 'x'",
            "DO $$ BEGIN END $$",
            "/* unterminated",
            "(SELECT 1)",
            "PRAGMA user_version",
            "SELECT\0",
            // PostgreSQL nests block comments: the SELECT is commented out.
            "/* /* */ SELECT */ DROP TABLE x",
            "/* /* */ SELECT 1",
            "SELECT_dangerous()",
            "selectx FROM t",
        ] {
            assert!(approved(sql).is_err(), "{sql:?}");
        }
    }

    #[test]
    fn timestamps_round_trip_through_postgres_and_iso_text() {
        for (text, millis) in [
            ("2024-01-02 03:04:05.678+00", 1704164645678),
            ("2024-01-02T03:04:05.678Z", 1704164645678),
            ("2024-01-02 12:04:05.678901+09", 1704164645678),
            ("2024-01-02 03:04:05.6789", 1704164645678),
            ("1969-12-31 23:59:59.9995+00", -1),
            ("1970-01-01T00:00:00Z", 0),
        ] {
            assert_eq!(parse_time(text).unwrap(), millis, "{text}");
        }
        assert_eq!(
            format_time(1704164645678).unwrap(),
            "2024-01-02T03:04:05.678Z"
        );
        assert_eq!(format_time(-1).unwrap(), "1969-12-31T23:59:59.999Z");
        for bad in ["infinity", "2024-13-01 00:00:00", "yesterday", ""] {
            assert!(parse_time(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn text_cells_decode_by_declared_type() {
        let ok = |shape: Shape, cell: Cell| decode_cell(&shape, &cell).unwrap().to_string();
        assert_eq!(ok(Shape::Int, Cell::Raw("-42".into())), "-42");
        assert_eq!(ok(Shape::Float, Cell::Raw("2.5".into())), "2.5");
        assert_eq!(ok(Shape::Bool, Cell::Raw("t".into())), "true");
        assert_eq!(ok(Shape::Bool, Cell::Int(0)), "false");
        assert_eq!(
            ok(
                Shape::Array(Box::new(Shape::Int)),
                Cell::Raw("\\x00ff".into())
            ),
            "[0, 255]"
        );
        assert_eq!(ok(Shape::Maybe(Box::new(Shape::Text)), Cell::Null), "None");
        for (shape, cell) in [
            (Shape::Int, Cell::Text("1".into())),
            (Shape::Int, Cell::Null),
            (Shape::Float, Cell::Raw("NaN".into())),
            (Shape::Bool, Cell::Raw("yes".into())),
            (Shape::Char, Cell::Raw("ab".into())),
            (Shape::Array(Box::new(Shape::Int)), Cell::Raw("00ff".into())),
        ] {
            assert!(decode_cell(&shape, &cell).is_err(), "{cell:?}");
        }
    }

    #[test]
    fn parameters_have_a_postgres_text_form() {
        let text = |p: Param| param_text(&p).unwrap();
        assert_eq!(text(Param::Null), None);
        assert_eq!(text(Param::Int(-7)).as_deref(), Some("-7"));
        assert_eq!(text(Param::Real(0.1)).as_deref(), Some("0.1"));
        assert_eq!(text(Param::Real(1e300)).as_deref(), Some("1e300"));
        assert_eq!(text(Param::Bool(false)).as_deref(), Some("f"));
        assert_eq!(text(Param::Bytes(vec![0, 171])).as_deref(), Some("\\x00ab"));
        assert_eq!(
            text(Param::Time(0)).as_deref(),
            Some("1970-01-01T00:00:00.000Z")
        );
    }
}
