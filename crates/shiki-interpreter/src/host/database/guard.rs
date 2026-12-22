//! How a policy's SQLite file is opened and what its statements may do
//! (ADR 0055). The native host provider compiles this file too (ADR 0349).
use crate::host::{Control, Deadline, LIMIT, Result};
use rusqlite::{
    Connection, OpenFlags, PrepFlags, Statement, TransactionBehavior,
    config::DbConfig,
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
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

/// One policy-owned SQLite file and its approved transactions.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::host) struct Database {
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
        let mut db = open(&self.path, read_only, &bounded)
            .map_err(|_| "cannot open approved SQLite database")?;

        // Only rusqlite may issue BEGIN/COMMIT/ROLLBACK. Restore that permission
        // before propagating any error, so Transaction::drop can roll back.
        let host = Arc::new(AtomicBool::new(true));
        let guard = host.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Transaction { .. }) {
                if guard.load(Ordering::Relaxed) {
                    return Authorization::Allow;
                }
                return Authorization::Deny;
            }
            authorize(ctx, read_only)
        }))?;
        let behavior = if read_only {
            TransactionBehavior::Deferred
        } else {
            TransactionBehavior::Immediate
        };
        let tx = db
            .transaction_with_behavior(behavior)
            .map_err(|_| "cannot start SQLite transaction")?;
        host.store(false, Ordering::Relaxed);
        let result = execute(&tx, plan, params, &bounded, read);
        host.store(true, Ordering::Relaxed);
        // SQLite diagnostics can contain schema text. Preserve our typed
        // validation errors without returning the driver's SQL details.
        let rows = result.map_err(|e| {
            if e.is::<rusqlite::Error>() {
                "SQLite transaction statement failed".into()
            } else {
                e
            }
        })?;
        if bounded.cancelled() {
            return Err("SQL transaction cancelled".into());
        }
        tx.commit().map_err(|_| "SQLite commit failed")?;
        Ok(rows)
    }
}

/// The bounds of a plan and of the parameter lists it is called with.
pub(in crate::host) fn valid(plan: &[String], statements: usize) -> bool {
    (1..=32).contains(&plan.len())
        && plan.iter().map(String::len).sum::<usize>() <= LIMIT
        && statements == plan.len()
}

pub(super) fn execute<T>(
    db: &Connection,
    plan: &[String],
    params: &[Vec<Sql>],
    control: &Control,
    read: impl FnOnce(&mut Statement<'_>, &[Sql], &Control) -> Result<T>,
) -> Result<T> {
    // ADR 0055 requires a fresh connection per call. Reuse the statement
    // for consecutive identical writes within this transaction only.
    // rusqlite's prepare_cached cannot retain SQLITE_PREPARE_NO_VTAB.
    let mut previous = None;
    for (index, (sql, args)) in plan.iter().zip(params).enumerate() {
        if control.cancelled() {
            return Err("SQL transaction cancelled".into());
        }
        let mut stmt = match previous.take() {
            Some((last, stmt)) if last == sql => stmt,
            _ => db
                .prepare_with_flags(sql, PrepFlags::SQLITE_PREPARE_NO_VTAB)
                .map_err(|_| "invalid or disallowed transaction statement")?,
        };
        if stmt.is_explain() != 0
            || stmt.parameter_count() != args.len()
            || (1..=args.len()).any(|i| stmt.parameter_name(i).is_some_and(|s| !s.starts_with('?')))
        {
            return Err("expected positional SQL parameters matching the statement".into());
        }
        if index + 1 == plan.len() {
            if !stmt.readonly() || stmt.column_count() == 0 {
                return Err("expected a final read-only query".into());
            }
            // Check names, nullability, scalar types and the aggregate 64 KiB
            // budget before committing, even after an otherwise valid write.
            return read(&mut stmt, args, control);
        }
        if stmt.readonly() || stmt.column_count() != 0 {
            return Err("expected a modifying statement without RETURNING".into());
        }
        if stmt.execute(params_from_iter(args))? != 1 {
            return Err("expected each statement to change exactly one row".into());
        }
        previous = Some((sql, stmt));
    }
    unreachable!("validated nonempty plan")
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
    let mut db = Connection::open_with_flags(parent.canonicalize()?.join(file), flags)?;
    interruptible(&mut db, control)?;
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
