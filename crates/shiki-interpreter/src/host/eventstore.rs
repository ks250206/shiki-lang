//! The database name is supplied exclusively by the host. Commands share
//! parameterized statements and never accept SQL text from the application.
use super::{Control, Deadline, LIMIT, Policy, Result, Value, database, int, string, text, web};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig, params,
};
use shiki_syntax::{Literal, Span};
use std::time::Instant;

const INIT: &str = "
CREATE TABLE IF NOT EXISTS shiki_events(
 position INTEGER PRIMARY KEY AUTOINCREMENT,
 stream TEXT NOT NULL, version INTEGER NOT NULL CHECK(version > 0), body TEXT NOT NULL,
 UNIQUE(stream,version)) STRICT;
CREATE TABLE IF NOT EXISTS shiki_snapshots(
 stream TEXT PRIMARY KEY, version INTEGER NOT NULL, body TEXT NOT NULL) STRICT;
CREATE TABLE IF NOT EXISTS shiki_documents(
 collection TEXT NOT NULL, key TEXT NOT NULL, body TEXT NOT NULL,
 PRIMARY KEY(collection,key)) STRICT;";

fn name(v: &Value) -> Result<&str> {
    let s = text(v);
    if s.is_empty() || s.len() > 256 || s.contains('\0') {
        return Err("expected a non-empty name of at most 256 bytes".into());
    }
    Ok(s)
}
fn body(v: &Value) -> Result<&str> {
    let s = text(v);
    if s.len() > LIMIT || serde_json::from_str::<serde_json::Value>(s).is_err() {
        return Err("expected a JSON value up to 64 KiB".into());
    }
    Ok(s)
}
fn optional(v: Option<Value>) -> Result<Value> {
    Ok(Value::variant(
        if v.is_some() { "Some" } else { "None" },
        v.into_iter().collect(),
        Span::default(),
    )
    .map_err(|d| d.message)?)
}
fn check_page(after: i64, limit: i64) -> Result<()> {
    if after < 0 || !(1..=256).contains(&limit) {
        return Err("expected a nonnegative cursor and a page size of 1..256".into());
    }
    Ok(())
}
impl Policy {
    pub(super) fn events(&self, ctrl: &Control, op: &str, a: &[Value]) -> Result<Value> {
        let path = self
            .event_store
            .as_ref()
            .ok_or_else(|| format!("permission denied: {op}"))?;
        if !path.is_absolute() {
            return Err("expected an absolute event store path".into());
        }
        let parent = path
            .parent()
            .ok_or("missing store directory")?
            .canonicalize()?;
        let path = parent.join(path.file_name().ok_or("missing store filename")?);
        let mut ctrl = ctrl.clone();
        ctrl.deadlines
            .push(Deadline::new(Instant::now() + self.timeout()));
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE;
        let mut db =
            Connection::open_with_flags(path, flags).map_err(|_| "cannot open event store")?;
        database::interruptible(&mut db, &ctrl)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
        db.set_limit(
            rusqlite::limits::Limit::SQLITE_LIMIT_LENGTH,
            (LIMIT * 2) as i32,
        )?;
        // Acquire the writer reservation *before* testing the stream version.
        // Competing processes therefore cannot both accept an expected version.
        let write = matches!(
            op,
            "EventStore.append" | "EventStore.save" | "EventStore.put" | "EventStore.remove"
        );
        db.execute_batch(INIT)?;
        let tx = db.transaction_with_behavior(if write {
            TransactionBehavior::Immediate
        } else {
            TransactionBehavior::Deferred
        })?;
        let answer = execute(&tx, op, a)?;
        if ctrl.cancelled() {
            return Err("event store operation cancelled".into());
        }
        tx.commit()?;
        Ok(answer)
    }
}

fn execute(db: &Connection, op: &str, a: &[Value]) -> Result<Value> {
    let head = |stream: &str| -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT COALESCE(MAX(version),0) FROM shiki_events WHERE stream=?1",
            [stream],
            |r| r.get(0),
        )
    };
    let unit = Value::Lit(Literal::Unit);
    match op {
        "EventStore.append" => {
            let stream = name(&a[0])?;
            let expected = a[1].integer();
            let current = head(stream)?;
            if current != expected {
                return Err(
                    format!("version conflict: expected {expected}, found {current}").into(),
                );
            }
            let version = current.checked_add(1).ok_or("stream version overflow")?;
            db.execute(
                "INSERT INTO shiki_events(stream,version,body) VALUES(?1,?2,?3)",
                params![stream, version, body(&a[2])?],
            )?;
            web::tuple(vec![int(version), int(db.last_insert_rowid())])
        }
        "EventStore.read" | "EventStore.subscribe" => {
            let (stream, query) = if op == "EventStore.read" {
                (
                    Some(name(&a[0])?),
                    "SELECT position,stream,version,body FROM shiki_events WHERE stream=?1 AND version>?2 ORDER BY version LIMIT ?3",
                )
            } else {
                (
                    None,
                    "SELECT position,stream,version,body FROM shiki_events WHERE position>?2 ORDER BY position LIMIT ?3",
                )
            };
            let after = a[a.len() - 2].integer();
            let limit = a[a.len() - 1].integer();
            check_page(after, limit)?;
            let mut statement = db.prepare(query)?;
            let mut rows = statement.query(params![stream, after, limit])?;
            let mut page = Vec::new();
            let mut size = 0;
            while let Some(row) = rows.next()? {
                let data: String = row.get(3)?;
                size += data.len();
                if size > 4 * 1024 * 1024 {
                    break;
                }
                page.push(web::tuple(vec![
                    int(row.get(0)?),
                    string(row.get(1)?),
                    int(row.get(2)?),
                    string(data),
                ])?);
            }
            web::list(page)
        }
        "EventStore.save" => {
            let stream = name(&a[0])?;
            let version = a[1].integer();
            if version < 0 || head(stream)? != version {
                return Err("snapshot version conflict".into());
            }
            db.execute(
                "INSERT INTO shiki_snapshots(stream,version,body) VALUES(?1,?2,?3)
                ON CONFLICT(stream) DO UPDATE SET version=excluded.version, body=excluded.body",
                params![stream, version, body(&a[2])?],
            )?;
            Ok(unit)
        }
        "EventStore.load" => {
            let row: Option<(i64, String)> = db
                .query_row(
                    "SELECT version,body FROM shiki_snapshots WHERE stream=?1",
                    [name(&a[0])?],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            optional(
                row.map(|(n, v)| web::tuple(vec![int(n), string(v)]))
                    .transpose()?,
            )
        }
        "EventStore.put" => {
            db.execute(
                "INSERT INTO shiki_documents(collection,key,body) VALUES(?1,?2,?3)
                ON CONFLICT(collection,key) DO UPDATE SET body=excluded.body",
                params![name(&a[0])?, name(&a[1])?, body(&a[2])?],
            )?;
            Ok(unit)
        }
        "EventStore.get" => {
            let data = db
                .query_row(
                    "SELECT body FROM shiki_documents WHERE collection=?1 AND key=?2",
                    [name(&a[0])?, name(&a[1])?],
                    |r| r.get(0),
                )
                .optional()?;
            optional(data.map(string))
        }
        "EventStore.remove" => {
            let n = db.execute(
                "DELETE FROM shiki_documents WHERE collection=?1 AND key=?2",
                [name(&a[0])?, name(&a[1])?],
            )?;
            Ok(Value::Lit(Literal::Bool(n == 1)))
        }
        "EventStore.keys" => {
            let limit = a[2].integer();
            check_page(0, limit)?;
            let mut stmt=db.prepare("SELECT key FROM shiki_documents WHERE collection=?1 AND key>?2 ORDER BY key LIMIT ?3")?;
            let mut items = vec![];
            for item in stmt.query_map(params![name(&a[0])?, text(&a[1]), limit], |r| r.get(0))? {
                items.push(string(item?));
            }
            web::list(items)
        }
        _ => unreachable!(),
    }
}
