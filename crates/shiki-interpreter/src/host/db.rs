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
mod common;
mod postgres;
mod sqlite;
mod statics;

use super::{Control, LIMIT, Result, Shape, Value, string, sync::handle, text};
use common::*;
use serde::Deserialize;
use shiki_syntax::{Literal, Span, TUPLE};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{Arc, Mutex},
};

pub(crate) use crate::schema::TIMESTAMP;
/// SQL by statement name.
pub type Statements = BTreeMap<String, String>;

/// Whether a policy may approve this SQL at all (ADR 0102).
pub fn approve_statement(sql: &str) -> std::result::Result<(), String> {
    approved(sql).map_err(|e| e.to_string())
}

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

    /// Add the statements of the libraries in `statements_from` (ADR 0474).
    /// `library` gives those of one library for one driver. No name may
    /// appear twice, even with the same SQL: the policy would not say whose
    /// statement it approves.
    pub(super) fn import(
        &mut self,
        library: &mut dyn FnMut(&str, &str) -> std::result::Result<Statements, String>,
    ) -> std::result::Result<(), String> {
        let (driver, statements, from) = match self {
            Self::Sqlite(c) => ("sqlite", &mut c.statements, &mut c.statements_from),
            Self::Postgres(c) => ("postgres", &mut c.statements, &mut c.statements_from),
        };
        let mut origin: BTreeMap<String, String> = BTreeMap::new();
        let mut seen = std::collections::BTreeSet::new();
        for name in std::mem::take(from) {
            if !seen.insert(name.clone()) {
                return Err(format!("statements_from names '{name}' twice"));
            }
            for (statement, sql) in library(&name, driver)? {
                if statements.contains_key(&statement) {
                    let other = match origin.get(&statement) {
                        Some(library) => format!("of library '{library}'"),
                        None => "of the policy itself".to_owned(),
                    };
                    return Err(format!(
                        "statement '{statement}' of library '{name}' has the name of a statement {other}"
                    ));
                }
                origin.insert(statement.clone(), name.clone());
                statements.insert(statement, sql);
            }
        }
        Ok(())
    }

    pub(super) fn statements(&self) -> &Statements {
        self.driver().statements()
    }

    fn driver(&self) -> &dyn Driver {
        match self {
            Self::Sqlite(c) => c,
            Self::Postgres(c) => c,
        }
    }
}

/// Typed positional values: `()` binds none, a tuple binds each item and
/// any other value binds itself. `None` binds SQL NULL.
fn params(input: &Value) -> Result<Vec<Param>> {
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
fn decode(reply: &Reply, shape: &Shape) -> Result<Value> {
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
                reply(driver.once(ctrl, sql, &params, kind)?)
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
