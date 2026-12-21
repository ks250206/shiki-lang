//! One policy-owned SQLite file. Guests choose a complete approved plan and
//! supply only typed positional values. No path or SQL comes from the guest.
use super::{Control, Deadline, LIMIT, Result, Shape, Value, array, array_buffer, structured};
use rusqlite::types::Value as Sql;
use rusqlite::{
    Connection, OpenFlags, PrepFlags, TransactionBehavior,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
    params_from_iter,
};
use serde::Deserialize;
use shiki_syntax::{Literal, TUPLE};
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
pub(super) struct Database {
    path: PathBuf,
    transactions: BTreeMap<String, Vec<String>>,
}

impl Database {
    pub(super) fn resolve(&mut self, base: &Path) -> Result<()> {
        self.path = std::path::absolute(base.join(&self.path))?;
        Ok(())
    }

    fn open(&self, read_only: bool, control: &Control) -> Result<Connection> {
        open(&self.path, read_only, control)
    }

    pub(super) fn run(
        &self,
        control: &Control,
        name: &str,
        params: &Value,
        typed: bool,
        shape: &Shape,
    ) -> Result<Value> {
        let plan = self
            .transactions
            .get(name)
            .ok_or("permission denied: Sql.transaction")?;
        let statements = if !typed {
            array(params)
        } else if plan.len() == 1 {
            std::slice::from_ref(params)
        } else if let Value::Variant(tag, fields, _) = params
            && tag == TUPLE
        {
            fields
        } else {
            return Err("expected a parameter tuple for the transaction".into());
        };
        if !(1..=32).contains(&plan.len())
            || plan.iter().map(String::len).sum::<usize>() > LIMIT
            || statements.len() != plan.len()
            || !typed && statements.iter().any(|v| array_buffer(v).len() > 256)
        {
            return Err("invalid transaction plan or parameter count".into());
        }

        let params = statements
            .iter()
            .map(|args| parameters(args, typed))
            .collect::<Result<Vec<_>>>()?;
        let mut bounded = control.clone();
        let limit = Instant::now() + Duration::from_secs(10);
        bounded.deadlines.push(Deadline::new(limit));
        let read_only = plan.len() == 1;
        let mut db = self
            .open(read_only, &bounded)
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
        let result = execute(&tx, plan, &params, shape, &bounded);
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

/// Open an existing regular SQLite file without URI parsing, creation or
/// following a final symlink, in SQLite's defensive mode (ADR 0055).
pub(super) fn open(path: &Path, read_only: bool, control: &Control) -> Result<Connection> {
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

pub(super) fn interruptible(db: &mut Connection, control: &Control) -> Result<()> {
    // SQLite does not call the VM progress hook while waiting for a lock.
    let commit = Arc::new(control.clone());
    let busy = commit.clone();
    db.busy_handler(Some(move |_| {
        if busy.cancelled() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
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

pub(super) fn authorize(ctx: AuthContext<'_>, read_only: bool) -> Authorization {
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

fn execute(
    db: &Connection,
    plan: &[String],
    params: &[Vec<Sql>],
    shape: &Shape,
    control: &Control,
) -> Result<Value> {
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
            return structured::rows(&mut stmt, args, shape, control);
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

pub(super) fn parameters(input: &Value, typed: bool) -> Result<Vec<Sql>> {
    if !typed
        && let crate::array::Buffer::Packed(p) = array_buffer(input)
        && p.kind == crate::array::Kind::Int
    {
        return Ok(p
            .data
            .iter()
            .map(|&word| Sql::Integer(word as i64))
            .collect());
    }
    let values = match input {
        _ if !typed => array(input),
        Value::Lit(Literal::Unit) => &[],
        Value::Variant(tag, items, _) if tag == TUPLE => items.as_ref(),
        _ => std::slice::from_ref(input),
    };
    if typed && values.len() > 256 {
        return Err("too many SQL parameters".into());
    }
    let mut remaining = LIMIT;
    values
        .iter()
        .map(|v| {
            let v = match v {
                Value::Variant(tag, _, _) if tag == "None" => return Ok(Sql::Null),
                Value::Variant(tag, items, _) if tag == "Some" => &items[0],
                _ => v,
            };
            let charge = match v {
                Value::Lit(Literal::String(s)) => s.len(),
                Value::Array(items, _) => items.len(),
                _ => 8,
            };
            if typed {
                remaining = remaining
                    .checked_sub(charge)
                    .ok_or("SQL parameters exceed 64 KiB")?;
            }
            Ok(match v {
                Value::Lit(Literal::Int(i)) => Sql::Integer(*i),
                Value::Lit(Literal::Bool(b)) => Sql::Integer(i64::from(*b)),
                Value::Lit(Literal::Float(f)) if f.is_finite() => Sql::Real(*f),
                Value::Lit(Literal::String(s)) => Sql::Text(s.as_str().to_owned()),
                Value::Array(..) => Sql::Blob(crate::standard::bytes(v)?),
                _ => return Err("invalid SQL parameter, expected finite value".into()),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn consecutive_writes_prepare_once_and_release_the_statement() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch("CREATE TABLE t (n INTEGER); INSERT INTO t VALUES (0)")
            .unwrap();
        // SQLite calls the authorizer at prepare time, not once per binding.
        let prepares = Arc::new(AtomicUsize::new(0));
        let count = prepares.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if matches!(ctx.action, AuthAction::Update { .. }) {
                count.fetch_add(1, Ordering::Relaxed);
            }
            authorize(ctx, false)
        }))
        .unwrap();
        let update = "UPDATE t SET n = n + ?1";
        let plan = [update.into(), update.into(), "SELECT n FROM t".into()];
        let params = [vec![Sql::Integer(3)], vec![Sql::Integer(4)], vec![]];
        let shape = Shape::Array(Box::new(Shape::Record(
            "Row".into(),
            BTreeMap::from([("n".into(), Shape::Int)]),
            Box::default(),
        )));
        let rows = execute(&db, &plan, &params, &shape, &Control::default()).unwrap();
        assert_eq!(rows.to_string(), "[Row { n: 7 }]");
        assert_eq!(prepares.load(Ordering::Relaxed), 1);
        db.close().unwrap();
    }
}
