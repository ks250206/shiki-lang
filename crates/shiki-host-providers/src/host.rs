//! What the policy and driver sources shared with the interpreter need from
//! their host. The native provider compiles the interpreter's own files, so
//! a grant means the same in both runtimes (ADR 0349).
#[cfg(feature = "ai")]
mod ai;
#[path = "../../shiki-interpreter/src/host/bound.rs"]
mod bound;
#[cfg(feature = "eventstore")]
mod eventstore;
#[cfg(feature = "sql")]
#[path = "../../shiki-interpreter/src/host/database/guard.rs"]
#[allow(dead_code)]
mod guard;
#[cfg(feature = "http3")]
mod http3;
#[cfg(feature = "net")]
pub(crate) mod network;
#[cfg(feature = "rpc")]
mod rpc;
#[cfg(feature = "serial")]
mod serial;
#[cfg(feature = "smtp")]
mod smtp;
#[cfg(feature = "webrtc")]
mod webrtc;

pub(crate) use crate::op::{Error, Result};
#[cfg(any(feature = "sql", feature = "serial"))]
use crate::op::{Flag, Waiting};
pub(in crate::host) use bound::Bound;
#[cfg(any(feature = "sql", feature = "serial"))]
use std::time::{Duration, Instant};

pub(crate) const LIMIT: usize = 65_536;
/// Open AI streams of one policy: the most tasks of a group.
#[cfg(feature = "ai")]
pub(crate) const AI_STREAMS: usize = 32;

#[cfg(feature = "sql")]
pub(crate) mod database {
    pub(in crate::host) use super::guard::{Idle, Owner, authorize, checkout, interruptible, open};
    pub(crate) use super::guard::{memory, readable, single};
}
#[cfg(feature = "db")]
pub(crate) mod db;

/// What can end a call on the thread of its task early: the cancellation of
/// the task and the deadlines of the call.
#[cfg(any(feature = "sql", feature = "serial"))]
#[derive(Clone)]
pub(crate) struct Control {
    pub task: u64,
    pub flag: Flag,
    pub deadlines: Vec<Deadline>,
}

#[cfg(any(feature = "sql", feature = "serial"))]
#[derive(Clone)]
pub(crate) struct Deadline(Instant);

#[cfg(any(feature = "sql", feature = "serial"))]
impl Deadline {
    pub fn new(end: Instant) -> Self {
        Self(end)
    }
}

#[cfg(any(feature = "sql", feature = "serial"))]
impl Control {
    pub fn new(args: &crate::op::Args<'_>) -> Self {
        Self {
            task: args.task,
            flag: args.cancel,
            deadlines: vec![],
        }
    }

    pub fn cancelled(&self) -> bool {
        self.flag.raised() || {
            let now = Instant::now();
            self.deadlines.iter().any(|d| d.0 <= now)
        }
    }

    /// Another thread may run tasks meanwhile: one of them can hold the lock
    /// this call waits for.
    pub fn pause(&self, wait: Duration) {
        self.blocking(|| std::thread::sleep(wait));
    }

    /// Run a blocking call that looks for a cancellation by itself.
    pub fn blocking<T>(&self, call: impl FnOnce() -> T) -> T {
        let _waiting = Waiting::new(self.task, std::task::Waker::noop().clone());
        call()
    }

    #[cfg(feature = "db")]
    pub async fn interrupt(&self) {
        let end = self.deadlines.iter().map(|d| d.0).min();
        let mut waiting = None;
        let cancelled = std::future::poll_fn(|cx| {
            waiting.get_or_insert_with(|| Waiting::new(self.task, cx.waker().clone()));
            // A cancellation from here on wakes this thread.
            if self.flag.raised() {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        });
        match end {
            Some(end) => {
                let _ = tokio::time::timeout_at(end.into(), cancelled).await;
            }
            None => cancelled.await,
        }
    }
}

/// The grants of `Sql.*`.
#[cfg(feature = "sql")]
#[derive(Default, serde::Deserialize)]
#[serde(default)]
pub(crate) struct SqlPolicy {
    pub sqlite: bool,
    database: Option<guard::Database>,
}

#[cfg(feature = "sql")]
impl SqlPolicy {
    pub fn resolve(&mut self, base: &std::path::Path) -> Result<()> {
        self.database.iter_mut().try_for_each(|d| d.resolve(base))
    }

    /// Run an approved transaction. `params` answers one list for each of
    /// the plan's statements. `read` decodes the rows.
    pub fn run<T>(
        &self,
        control: &Control,
        name: &str,
        typed: bool,
        params: impl FnOnce(usize) -> Result<Vec<Vec<rusqlite::types::Value>>>,
        read: impl FnOnce(
            &mut rusqlite::Statement<'_>,
            &[rusqlite::types::Value],
            &Control,
        ) -> Result<T>,
    ) -> Result<T> {
        let database = self.database.as_ref();
        let database = database.ok_or_else(|| {
            let op = if typed {
                "Sql.transaction_params"
            } else {
                "Sql.transaction"
            };
            format!("permission denied: {op}")
        })?;
        let plan = database.plan(name)?;
        let params = params(plan.len())?;
        if !guard::valid(plan, params.len()) || params.iter().any(|p| !typed && p.len() > 256) {
            return Err("invalid transaction plan or parameter count".into());
        }
        database.transact(control, plan, &params, read)
    }
}

#[cfg(all(test, feature = "sql"))]
impl Default for Control {
    fn default() -> Self {
        Self {
            task: 0,
            flag: Flag(std::ptr::null()),
            deadlines: vec![],
        }
    }
}

#[cfg(all(test, feature = "sql", unix))]
#[test]
fn sqlite_progress_uses_only_the_current_task_flag() {
    use std::sync::atomic::{AtomicU32, Ordering};
    let file = tempfile::NamedTempFile::new().unwrap();
    rusqlite::Connection::open(file.path()).unwrap().execute_batch(
        "CREATE TABLE t(n); WITH RECURSIVE a(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM a WHERE n<2000) INSERT INTO t SELECT * FROM a"
    ).unwrap();
    let db: guard::Database = serde_json::from_value(serde_json::json!({
        "path": file.path(), "transactions": {"sum": ["SELECT sum(n) FROM t"]}
    }))
    .unwrap();
    let run = |flag: &AtomicU32, cancel, prior_runs| {
        let control = Control {
            flag: Flag(flag),
            ..Control::default()
        };
        db.transact(
            &control,
            db.plan("sum").unwrap(),
            &[vec![]],
            |stmt, _, _| {
                assert_eq!(stmt.get_status(rusqlite::StatementStatus::Run), prior_runs);
                // Raise only after the host's pre-execution check. The VM must
                // interrupt inside step, independently of the pre-commit check.
                if cancel {
                    flag.store(1, Ordering::SeqCst);
                }
                let value = stmt.query_row([], |row| row.get::<_, i64>(0));
                if cancel {
                    assert_eq!(
                        value.unwrap_err().sqlite_error_code(),
                        Some(rusqlite::ErrorCode::OperationInterrupted)
                    );
                } else {
                    assert_eq!(value.unwrap(), 2_001_000);
                }
                Ok(())
            },
        )
    };
    let first = AtomicU32::new(0);
    assert!(run(&first, true, 0).is_err());
    let old = AtomicU32::new(0);
    run(&old, false, 0).unwrap();
    old.store(1, Ordering::SeqCst);
    run(&AtomicU32::new(0), false, 1).unwrap();
    assert!(run(&AtomicU32::new(0), true, 2).is_err());
}
