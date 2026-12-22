//! The store and its commands. The native host provider compiles this file
//! too (ADR 0349).
use crate::host::{Control, Deadline, LIMIT, Result, database};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, TransactionBehavior, config::DbConfig, params,
};
use std::{
    path::Path,
    time::{Duration, Instant},
};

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

/// One checked operation with borrowed arguments.
#[derive(Clone, Copy)]
pub(in crate::host) enum Command<'a> {
    Append(&'a str, i64, &'a str),
    /// A page of one stream after a version, or of all after a position.
    Read(Option<&'a str>, i64, i64),
    Save(&'a str, i64, &'a str),
    Load(&'a str),
    Put(&'a str, &'a str, &'a str),
    Get(&'a str, &'a str),
    Remove(&'a str, &'a str),
    Keys(&'a str, &'a str, i64),
}

/// Position, stream, version and body.
pub(in crate::host) type Event = (i64, String, i64, String);

pub(in crate::host) enum Answer {
    Unit,
    Flag(bool),
    /// The version and the position of a new event.
    Added(i64, i64),
    Events(Vec<Event>),
    Snapshot(Option<(i64, String)>),
    Document(Option<String>),
    Keys(Vec<String>),
}

fn name(s: &str) -> Result<&str> {
    if s.is_empty() || s.len() > 256 || s.contains('\0') {
        return Err("expected a non-empty name of at most 256 bytes".into());
    }
    Ok(s)
}
fn body(s: &str) -> Result<&str> {
    if s.len() > LIMIT || serde_json::from_str::<serde_json::Value>(s).is_err() {
        return Err("expected a JSON value up to 64 KiB".into());
    }
    Ok(s)
}
fn check_page(after: i64, limit: i64) -> Result<()> {
    if after < 0 || !(1..=256).contains(&limit) {
        return Err("expected a nonnegative cursor and a page size of 1..256".into());
    }
    Ok(())
}

/// Run `command` in one transaction on the store of the policy.
pub(in crate::host) fn transact(
    store: Option<&Path>,
    timeout: Duration,
    ctrl: &Control,
    op: &str,
    command: Command<'_>,
) -> Result<Answer> {
    let path = store.ok_or_else(|| format!("permission denied: {op}"))?;
    if !path.is_absolute() {
        return Err("expected an absolute event store path".into());
    }
    let parent = path
        .parent()
        .ok_or("missing store directory")?
        .canonicalize()?;
    let path = parent.join(path.file_name().ok_or("missing store filename")?);
    let mut ctrl = ctrl.clone();
    ctrl.deadlines.push(Deadline::new(Instant::now() + timeout));
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW
        | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE;
    let mut db = Connection::open_with_flags(path, flags).map_err(|_| "cannot open event store")?;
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
        command,
        Command::Append(..) | Command::Save(..) | Command::Put(..) | Command::Remove(..)
    );
    db.execute_batch(INIT)?;
    let tx = db.transaction_with_behavior(if write {
        TransactionBehavior::Immediate
    } else {
        TransactionBehavior::Deferred
    })?;
    let answer = execute(&tx, command)?;
    if ctrl.cancelled() {
        return Err("event store operation cancelled".into());
    }
    tx.commit()?;
    Ok(answer)
}

fn execute(db: &Connection, command: Command<'_>) -> Result<Answer> {
    let head = |stream: &str| -> rusqlite::Result<i64> {
        db.query_row(
            "SELECT COALESCE(MAX(version),0) FROM shiki_events WHERE stream=?1",
            [stream],
            |r| r.get(0),
        )
    };
    Ok(match command {
        Command::Append(stream, expected, data) => {
            let stream = name(stream)?;
            let current = head(stream)?;
            if current != expected {
                return Err(
                    format!("version conflict: expected {expected}, found {current}").into(),
                );
            }
            let version = current.checked_add(1).ok_or("stream version overflow")?;
            db.execute(
                "INSERT INTO shiki_events(stream,version,body) VALUES(?1,?2,?3)",
                params![stream, version, body(data)?],
            )?;
            Answer::Added(version, db.last_insert_rowid())
        }
        Command::Read(stream, after, limit) => {
            let query = if stream.is_some() {
                "SELECT position,stream,version,body FROM shiki_events WHERE stream=?1 AND version>?2 ORDER BY version LIMIT ?3"
            } else {
                "SELECT position,stream,version,body FROM shiki_events WHERE position>?2 ORDER BY position LIMIT ?3"
            };
            let stream = stream.map(name).transpose()?;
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
                page.push((row.get(0)?, row.get(1)?, row.get(2)?, data));
            }
            Answer::Events(page)
        }
        Command::Save(stream, version, data) => {
            let stream = name(stream)?;
            if version < 0 || head(stream)? != version {
                return Err("snapshot version conflict".into());
            }
            db.execute(
                "INSERT INTO shiki_snapshots(stream,version,body) VALUES(?1,?2,?3)
                ON CONFLICT(stream) DO UPDATE SET version=excluded.version, body=excluded.body",
                params![stream, version, body(data)?],
            )?;
            Answer::Unit
        }
        Command::Load(stream) => Answer::Snapshot(
            db.query_row(
                "SELECT version,body FROM shiki_snapshots WHERE stream=?1",
                [name(stream)?],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?,
        ),
        Command::Put(collection, key, data) => {
            db.execute(
                "INSERT INTO shiki_documents(collection,key,body) VALUES(?1,?2,?3)
                ON CONFLICT(collection,key) DO UPDATE SET body=excluded.body",
                params![name(collection)?, name(key)?, body(data)?],
            )?;
            Answer::Unit
        }
        Command::Get(collection, key) => Answer::Document(
            db.query_row(
                "SELECT body FROM shiki_documents WHERE collection=?1 AND key=?2",
                [name(collection)?, name(key)?],
                |r| r.get(0),
            )
            .optional()?,
        ),
        Command::Remove(collection, key) => {
            let n = db.execute(
                "DELETE FROM shiki_documents WHERE collection=?1 AND key=?2",
                [name(collection)?, name(key)?],
            )?;
            Answer::Flag(n == 1)
        }
        Command::Keys(collection, after, limit) => {
            check_page(0, limit)?;
            let mut stmt = db.prepare("SELECT key FROM shiki_documents WHERE collection=?1 AND key>?2 ORDER BY key LIMIT ?3")?;
            let found = stmt.query_map(params![name(collection)?, after, limit], |r| r.get(0))?;
            Answer::Keys(found.collect::<rusqlite::Result<_>>()?)
        }
    })
}
