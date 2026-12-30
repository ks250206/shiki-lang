//! How a policy's SQLite file is opened and what its statements may do
//! (ADR 0055). The native host provider compiles this file too (ADR 0349).
use crate::host::{Control, Deadline, LIMIT, Result};
use rusqlite::{
    Connection, OpenFlags, PrepFlags, Statement,
    config::DbConfig,
    ffi,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
    params_from_iter,
    types::Value as Sql,
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[path = "pool.rs"]
mod pool;
#[path = "statements.rs"]
mod statements;
pub(in crate::host) use pool::{Idle, Owner, checkout};
use statements::Statements;

#[cfg(test)]
pub(super) fn execute<T>(
    db: Connection,
    plan: &[String],
    params: &[Vec<Sql>],
    control: &Control,
    read: impl FnOnce(&mut Statement<'_>, &[Sql], &Control) -> Result<T>,
) -> Result<T> {
    let mut cache = Statements::new(db);
    let result = cache.execute(plan, params, control, read);
    cache.close();
    result
}

/// One policy-owned SQLite file and its approved transactions.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Database {
    #[serde(skip)]
    idle: Idle,
    path: PathBuf,
    transactions: BTreeMap<String, Vec<String>>,
}

impl Database {
    pub(in crate::host) fn resolve(&mut self, base: &Path) -> Result<()> {
        self.path = std::path::absolute(base.join(&self.path))?;
        Ok(())
    }

    pub(in crate::host) fn plan(&self, name: &str) -> Result<&[String]> {
        let plan = self.transactions.get(name);
        Ok(plan.ok_or("permission denied: Sql.transaction")?)
    }

    fn owner(&self) -> Owner<'_> {
        Owner {
            path: &self.path,
            idle: &self.idle,
        }
    }

    /// Run one approved plan. `read` decodes the final query's rows before
    /// the commit.
    pub(in crate::host) fn transact<T>(
        &self,
        control: &Control,
        plan: &[String],
        params: &[Vec<Sql>],
        read: impl FnOnce(&mut Statement<'_>, &[Sql], &Control) -> Result<T>,
    ) -> Result<T> {
        let mut bounded = control.clone();
        let limit = Instant::now() + Duration::from_secs(10);
        bounded.deadlines.push(Deadline::new(limit));
        let read_only = plan.len() == 1;
        let lease = checkout(self.owner(), read_only, &bounded)
            .map_err(|_| "cannot open approved SQLite database")?;
        let result = lease.run(plan, params, &bounded, read);
        // SQLite diagnostics can contain schema text. Preserve our typed
        // validation errors without returning the driver's SQL details.
        result.map_err(|e| {
            if e.is::<rusqlite::Error>() {
                "SQLite transaction statement failed".into()
            } else {
                e
            }
        })
    }
}

/// The bounds of a plan and of the parameter lists it is called with.
pub(in crate::host) fn valid(plan: &[String], statements: usize) -> bool {
    (1..=32).contains(&plan.len())
        && plan.iter().map(String::len).sum::<usize>() <= LIMIT
        && statements == plan.len()
}

/// The private in-memory database of `Sql.query`: pure expressions only.
pub(crate) fn memory(control: &Control) -> Result<Connection> {
    let mut db = Connection::open_in_memory()?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, LIMIT as i32)?;
    db.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, LIMIT as i32)?;
    db.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } => Authorization::Allow,
        AuthAction::Function {
            function_name: "sum" | "min" | "max" | "count" | "abs",
        } => Authorization::Allow,
        _ => Authorization::Deny,
    }))?;
    let guard = control.clone();
    let mut remaining = 1000;
    db.progress_handler(
        1000,
        Some(move || {
            remaining -= 1;
            remaining <= 0 || guard.cancelled()
        }),
    )?;
    Ok(db)
}

/// The value of a `Sql.query_int` statement.
pub(crate) fn single(db: &Connection, sql: &str, args: &[Sql]) -> Result<i64> {
    let mut stmt = readable(db, sql)?;
    if stmt.column_count() != 1 {
        return Err("expected one read-only column".into());
    }
    let mut rows = stmt.query(params_from_iter(args))?;
    let n = rows.next()?.ok_or("missing row")?.get(0)?;
    if rows.next()?.is_some() {
        return Err("expected one row".into());
    }
    Ok(n)
}

pub(crate) fn readable<'a>(db: &'a Connection, sql: &str) -> Result<Statement<'a>> {
    let stmt = db.prepare(sql)?;
    if !stmt.readonly() {
        return Err("expected a read-only query".into());
    }
    Ok(stmt)
}

/// Open an existing regular SQLite file without URI parsing, creation or
/// following a final symlink, in SQLite's defensive mode (ADR 0055).
pub(in crate::host) fn open(path: &Path, read_only: bool, control: &Control) -> Result<Connection> {
    let mut db = configured(path, read_only)?;
    interruptible(&mut db, control)?;
    Ok(db)
}

fn configured(path: &Path, read_only: bool) -> Result<Connection> {
    if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
        return Err("expected an existing regular SQLite database".into());
    }
    let mode = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    };
    // Do not inherit rusqlite's URI parsing or create-if-missing defaults.
    let flags = mode
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_NOFOLLOW
        | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE;
    // Resolve aliases such as macOS /var in the trusted parent directory,
    // leaving the final component for SQLite's no-follow check.
    let parent = path.parent().ok_or("missing database directory")?;
    let file = path.file_name().ok_or("missing database filename")?;
    let db = Connection::open_with_flags(parent.canonicalize()?.join(file), flags)?;
    if read_only {
        db.pragma_update(None, "query_only", true)?;
    }
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_FKEY, true)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, LIMIT as i32)?;
    db.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, LIMIT as i32)?;
    db.set_limit(Limit::SQLITE_LIMIT_VARIABLE_NUMBER, 256)?;
    db.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
    Ok(db)
}

pub(in crate::host) fn interruptible(db: &mut Connection, control: &Control) -> Result<()> {
    // SQLite does not call the VM progress hook while waiting for a lock.
    let commit = Arc::new(control.clone());
    let busy = commit.clone();
    db.busy_handler(Some(move |_| {
        if busy.cancelled() {
            return false;
        }
        busy.pause(Duration::from_millis(2));
        !busy.cancelled()
    }))?;
    let progress = commit.clone();
    let mut remaining = 1000;
    db.progress_handler(
        1000,
        Some(move || {
            remaining -= 1;
            remaining <= 0 || progress.cancelled()
        }),
    )?;
    db.commit_hook(Some(move || commit.cancelled()))?;
    Ok(())
}

pub(in crate::host) fn authorize(ctx: AuthContext<'_>, read_only: bool) -> Authorization {
    if ctx.accessor.is_some() || ctx.database_name.is_some_and(|db| db != "main") {
        return Authorization::Deny;
    }
    match ctx.action {
        AuthAction::Select | AuthAction::Read { .. } => Authorization::Allow,
        AuthAction::Function {
            function_name: "sum" | "min" | "max" | "count" | "avg" | "abs" | "coalesce",
        } => Authorization::Allow,
        AuthAction::Insert { .. } | AuthAction::Update { .. } | AuthAction::Delete { .. }
            if !read_only =>
        {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }
}

#[cfg(all(test, unix))]
#[path = "pool_tests.rs"]
mod pool_tests;
