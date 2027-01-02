//! Per-connection FIFO. Keep lifetime extension private to this module.
use super::*;
use std::{collections::VecDeque, rc::Rc};

const STATEMENT_LIMIT: usize = 32;

// Field order is significant. Finalize all statements before closing db.
// Rc provides a stable address and is never cloned or exposed. The only
// references into the allocation are shared, even when installing hooks.
pub(super) struct Statements {
    statements: VecDeque<(String, Statement<'static>)>,
    /// The runtime's own transaction control: at most three texts.
    host: Vec<(&'static str, Statement<'static>)>,
    db: Rc<Connection>,
}

// SAFETY: Connection is Send. The Rc and its dependent statements always
// travel together under exclusive ownership, never between active calls.
unsafe impl Send for Statements {}

impl Statements {
    pub(super) fn new(db: Connection) -> Self {
        Self {
            statements: VecDeque::new(),
            host: Vec::new(),
            db: Rc::new(db),
        }
    }

    pub(super) fn db(&self) -> &Connection {
        &self.db
    }

    #[cfg(test)]
    pub(super) fn close(self) {
        drop(self.statements);
        drop(self.host);
        Rc::try_unwrap(self.db).unwrap().close().unwrap();
    }

    /// Run a statement of the runtime, never one of a policy. The authorizer
    /// must allow it while `Session::host` is set. It is reset on return, so
    /// it holds no lock and does not keep a transaction open.
    pub(super) fn host<T>(
        &mut self,
        sql: &'static str,
        run: impl FnOnce(&mut Statement<'_>) -> rusqlite::Result<T>,
    ) -> Result<T> {
        let slot = match self.host.iter().position(|(key, _)| *key == sql) {
            Some(slot) => slot,
            None => {
                // SAFETY: as in `cache`.
                let db: &'static Connection = unsafe { &*Rc::as_ptr(&self.db) };
                let stmt = db.prepare_with_flags(sql, PrepFlags::SQLITE_PREPARE_PERSISTENT)?;
                self.host.push((sql, stmt));
                self.host.len() - 1
            }
        };
        Ok(run(&mut self.host[slot].1)?)
    }

    fn cache(&mut self, sql: &str) -> Result<usize> {
        if let Some(i) = self.statements.iter().position(|(key, _)| key == sql) {
            return Ok(i);
        }
        // SAFETY: this private cache owns the stable allocation until after
        // the FIFO drops. Never expose the extended lifetime to a reader.
        let db: &'static Connection = unsafe { &*Rc::as_ptr(&self.db) };
        let flags = PrepFlags::SQLITE_PREPARE_NO_VTAB | PrepFlags::SQLITE_PREPARE_PERSISTENT;
        let stmt = db
            .prepare_with_flags(sql, flags)
            .map_err(|_| "invalid or disallowed transaction statement")?;
        if self.statements.len() == STATEMENT_LIMIT {
            self.statements.pop_front();
        }
        self.statements.push_back((sql.to_owned(), stmt));
        Ok(self.statements.len() - 1)
    }

    pub(super) fn reset(&self) -> bool {
        // SAFETY: exclusive checkout, all Rows have dropped. Neither reset
        // nor clearing bindings finalizes a statement during traversal.
        unsafe {
            let db = self.db.handle();
            let mut stmt = ffi::sqlite3_next_stmt(db, std::ptr::null_mut());
            let mut ok = true;
            while !stmt.is_null() {
                ok &= ffi::sqlite3_reset(stmt) == ffi::SQLITE_OK;
                ok &= ffi::sqlite3_clear_bindings(stmt) == ffi::SQLITE_OK;
                stmt = ffi::sqlite3_next_stmt(db, stmt);
            }
            ok
        }
    }

    pub(super) fn single<T>(
        &mut self,
        sql: &str,
        run: impl FnOnce(&Connection, &mut Statement<'_>) -> Result<T>,
    ) -> Result<T> {
        let slot = self.cache(sql)?;
        run(&self.db, &mut self.statements[slot].1)
    }

    pub(super) fn execute<T>(
        &mut self,
        plan: &[String],
        params: &[Vec<Sql>],
        control: &Control,
        read: impl FnOnce(&mut Statement<'_>, &[Sql], &Control) -> Result<T>,
    ) -> Result<T> {
        for (index, (sql, args)) in plan.iter().zip(params).enumerate() {
            if control.cancelled() {
                return Err("SQL transaction cancelled".into());
            }
            let slot = self.cache(sql)?;
            let stmt = &mut self.statements[slot].1;
            if stmt.is_explain() != 0
                || stmt.parameter_count() != args.len()
                || (1..=args.len())
                    .any(|i| stmt.parameter_name(i).is_some_and(|s| !s.starts_with('?')))
            {
                return Err("expected positional SQL parameters matching the statement".into());
            }
            if index + 1 == plan.len() {
                if !stmt.readonly() || stmt.column_count() == 0 {
                    return Err("expected a final read-only query".into());
                }
                // Check names, nullability, scalar types and the aggregate 64 KiB
                // budget before committing, even after an otherwise valid write.
                return read(stmt, args, control);
            }
            if stmt.readonly() || stmt.column_count() != 0 {
                return Err("expected a modifying statement without RETURNING".into());
            }
            if stmt.execute(params_from_iter(args))? != 1 {
                return Err("expected each statement to change exactly one row".into());
            }
            stmt.clear_bindings();
        }
        unreachable!("validated nonempty plan")
    }
}
