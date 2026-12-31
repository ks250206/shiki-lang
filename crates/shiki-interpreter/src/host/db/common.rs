//! What every database driver shares, without a program value: parameters,
//! cells, limits, the driver interface and the statements a policy may
//! approve. The native host provider compiles this file, the drivers and
//! `database/guard.rs` as well, so both runtimes enforce the same rules
//! (ADR 0349).
use crate::host::{Control, LIMIT, Result};
use std::{collections::BTreeMap, sync::OnceLock};

/// At most this many positional parameters per statement.
pub(super) const MAX_PARAMS: usize = 256;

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
    /// Run one approved statement outside a transaction.
    fn once(&self, ctrl: &Control, sql: &str, params: &[Param], kind: Kind) -> Result<Reply> {
        let mut session = self.open(ctrl, false)?;
        session.run(ctrl, sql, params, kind, self.limits())
    }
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

/// A program reads no packages, so it takes only a policy that contains every
/// statement it approves (ADR 0474). `Policy::parse_with` adds the statements
/// of the libraries and clears the list before this check.
pub(super) fn complete(statements_from: &[String]) -> Result<()> {
    if statements_from.is_empty() {
        return Ok(());
    }
    Err("the database policy names libraries in statements_from; write the complete policy with 'shiki policy bundle' and use that file".into())
}

/// Statements the runtime itself issues are never accepted from a policy,
/// and a policy statement must start with a data-manipulation keyword. The
/// SQLite authorizer and PostgreSQL's single-statement extended protocol
/// enforce the rest.
pub(super) fn approved(sql: &str) -> Result<()> {
    let invalid = || -> crate::host::Error { "invalid statement in the database policy".into() };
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
    let invalid = || -> crate::host::Error { "invalid timestamp".into() };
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

pub(super) fn bytea(text: &str) -> Result<Vec<u8>> {
    let hex = text
        .strip_prefix("\\x")
        .ok_or("expected bytea hex format")?;
    Ok(hex::decode(hex).map_err(|_| "invalid bytea hex")?)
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
