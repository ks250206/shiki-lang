//! The SQLite driver of ADR 0102. It opens the policy's existing file with
//! the hardening of ADR 0055 and the same authorizer: the main database's
//! tables only, data statements only, transaction control by the runtime.
use super::{Cell, Driver, Kind, Limits, Param, Reply, Session, approved};
use crate::host::{
    Bound, Control, Deadline, Result,
    database::{authorize, interruptible, open},
};
use rusqlite::{
    Connection, ErrorCode, PrepFlags, hooks::AuthAction, hooks::AuthContext, hooks::Authorization,
    params_from_iter, types::Value as Sql, types::ValueRef,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Config {
    path: PathBuf,
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    row_limit: Bound<1000, 100_000>,
    #[serde(default)]
    result_limit: Bound<{ crate::host::LIMIT }, 1_048_576>,
    statements: BTreeMap<String, String>,
}

impl Config {
    pub(super) fn resolve(&mut self, base: &Path) -> Result<()> {
        self.path = std::path::absolute(base.join(&self.path))?;
        Ok(())
    }
}

impl Config {
    /// The parameter count and column names of an approved statement,
    /// prepared read-only against the policy's file when it exists, for
    /// `shiki check --policy` (ADR 0210). `Err` is the reason it does not
    /// prepare.
    pub(super) fn describe(
        &self,
        sql: &str,
    ) -> Option<std::result::Result<(usize, Vec<String>), String>> {
        if !self.path.is_file() {
            return None;
        }
        let flags =
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = match Connection::open_with_flags(&self.path, flags) {
            Ok(db) => db,
            Err(_) => return Some(Err("cannot open approved SQLite database".into())),
        };
        Some(
            match db.prepare_with_flags(sql, PrepFlags::SQLITE_PREPARE_NO_VTAB) {
                Ok(stmt) => Ok((
                    stmt.parameter_count(),
                    stmt.column_names().into_iter().map(String::from).collect(),
                )),
                Err(e) => Err(e.to_string()),
            },
        )
    }
}

impl Driver for Config {
    fn statements(&self) -> &BTreeMap<String, String> {
        &self.statements
    }

    fn limits(&self) -> Limits {
        Limits {
            rows: self.row_limit.0,
            bytes: self.result_limit.0,
        }
    }

    fn open(&self, ctrl: &Control, transaction: bool) -> Result<Box<dyn Session>> {
        let read_only = self.read_only;
        let mut db = open(&self.path, read_only, &bounded(ctrl))
            .map_err(|_| "connect: cannot open approved SQLite database")?;
        // Only the runtime may issue BEGIN/COMMIT/ROLLBACK.
        let host = Arc::new(AtomicBool::new(true));
        let guard = host.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Transaction { .. }) {
                return if guard.load(Ordering::Relaxed) {
                    Authorization::Allow
                } else {
                    Authorization::Deny
                };
            }
            authorize(ctx, read_only)
        }))?;
        if transaction {
            let begin = if read_only {
                "BEGIN DEFERRED"
            } else {
                "BEGIN IMMEDIATE"
            };
            db.execute_batch(begin).map_err(failure)?;
        }
        host.store(false, Ordering::Relaxed);
        Ok(Box::new(Sqlite {
            db,
            host,
            open: transaction,
        }))
    }
}

/// A deadline of at most 10 seconds per call, as in ADR 0055.
fn bounded(ctrl: &Control) -> Control {
    let mut bounded = ctrl.clone();
    bounded
        .deadlines
        .push(Deadline::new(Instant::now() + Duration::from_secs(10)));
    bounded
}

struct Sqlite {
    db: Connection,
    host: Arc<AtomicBool>,
    /// A transaction has begun and not yet ended.
    open: bool,
}

/// Driver messages can contain schema text; keep only the error class.
fn failure(e: rusqlite::Error) -> crate::host::Error {
    match e.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation) => "constraint: SQLite constraint failed".into(),
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => {
            "conflict: SQLite database is busy".into()
        }
        Some(ErrorCode::OperationInterrupted) => "timeout: SQLite statement interrupted".into(),
        _ => "query: SQLite statement failed".into(),
    }
}

fn value(param: &Param) -> Result<Sql> {
    Ok(match param {
        Param::Null => Sql::Null,
        Param::Int(n) => Sql::Integer(*n),
        Param::Real(f) => Sql::Real(*f),
        Param::Bool(b) => Sql::Integer(i64::from(*b)),
        Param::Text(s) => Sql::Text(s.clone()),
        Param::Bytes(b) => Sql::Blob(b.clone()),
        // ISO 8601 text sorts chronologically and works with SQLite's date functions.
        Param::Time(ms) => Sql::Text(super::format_time(*ms)?),
    })
}

fn cell(v: ValueRef<'_>) -> Result<Cell> {
    Ok(match v {
        ValueRef::Null => Cell::Null,
        ValueRef::Integer(n) => Cell::Int(n),
        ValueRef::Real(f) => Cell::Real(f),
        ValueRef::Text(s) => Cell::Text(std::str::from_utf8(s)?.to_owned()),
        ValueRef::Blob(b) => Cell::Bytes(b.to_vec()),
    })
}

impl Session for Sqlite {
    fn run(
        &mut self,
        ctrl: &Control,
        sql: &str,
        params: &[Param],
        kind: Kind,
        limits: Limits,
    ) -> Result<Reply> {
        approved(sql)?;
        let ctrl = bounded(ctrl);
        // A transaction spans calls; every call checks its own deadline.
        interruptible(&mut self.db, &ctrl)?;
        let args = params.iter().map(value).collect::<Result<Vec<_>>>()?;
        let mut stmt = self
            .db
            .prepare_with_flags(sql, PrepFlags::SQLITE_PREPARE_NO_VTAB)
            .map_err(|_| "query: invalid or disallowed statement")?;
        if stmt.is_explain() != 0
            || stmt.parameter_count() != args.len()
            || (1..=args.len()).any(|i| stmt.parameter_name(i).is_some_and(|s| !s.starts_with('?')))
        {
            return Err("query: expected positional parameters matching the statement".into());
        }
        let columns = stmt.column_count();
        match kind {
            Kind::Query if columns == 0 => {
                return Err("query: statement returns no rows; use Db.execute".into());
            }
            Kind::Execute if columns != 0 => {
                return Err("query: statement returns rows; use Db.query".into());
            }
            _ => {}
        }
        let mut reply = Reply {
            columns: stmt.column_names().map(String::from).collect(),
            ..Reply::default()
        };
        if kind == Kind::Execute {
            reply.affected = stmt.execute(params_from_iter(args)).map_err(failure)? as u64;
            return Ok(reply);
        }
        let mut rows = stmt.query(params_from_iter(args)).map_err(failure)?;
        let mut used = 0;
        while let Some(row) = rows.next().map_err(failure)? {
            if ctrl.cancelled() {
                return Err("timeout: SQL query cancelled".into());
            }
            let cells = (0..columns)
                .map(|i| cell(row.get_ref(i)?))
                .collect::<Result<Vec<_>>>()?;
            reply.push(cells, limits, &mut used)?;
        }
        Ok(reply)
    }

    fn finish(&mut self, ctrl: &Control, commit: bool) -> Result<()> {
        if !std::mem::take(&mut self.open) {
            return Err("transaction: already finished".into());
        }
        interruptible(&mut self.db, &bounded(ctrl))?;
        self.host.store(true, Ordering::Relaxed);
        let result = self
            .db
            .execute_batch(if commit { "COMMIT" } else { "ROLLBACK" });
        if result.is_err() && commit {
            // A failed COMMIT leaves the transaction open; end it here.
            let _ = self.db.execute_batch("ROLLBACK");
        }
        self.host.store(false, Ordering::Relaxed);
        result.map_err(|e| match failure(e).to_string() {
            m if m.starts_with("query:") => "transaction: SQLite commit failed".into(),
            m => m.into(),
        })
    }
}

impl Drop for Sqlite {
    fn drop(&mut self) {
        if self.open {
            // Closing would roll back as well; say so explicitly.
            self.host.store(true, Ordering::Relaxed);
            let _ = self.db.execute_batch("ROLLBACK");
        }
    }
}
