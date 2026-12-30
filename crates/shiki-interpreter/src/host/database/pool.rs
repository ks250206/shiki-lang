//! Exclusive SQLite sessions for one immutable policy (ADR 0413).
use super::*;

const IDLE_PER_MODE: usize = 4;
const IDLE_TIME: Duration = Duration::from_secs(60);

/// The idle sessions of one grant. Another grant never sees them, even if it
/// names the same file.
pub(in crate::host) type Idle = Mutex<Vec<Session>>;

#[derive(PartialEq)]
struct File {
    path: PathBuf,
    #[cfg(unix)]
    id: (u64, u64),
}

fn identify(path: &Path) -> Result<File> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    if !path.is_absolute() {
        return Err("expected absolute database path".into());
    }
    let path = path
        .parent()
        .ok_or("missing directory")?
        .canonicalize()?
        .join(path.file_name().ok_or("missing filename")?);
    let info = path.symlink_metadata()?;
    if !info.is_file() {
        return Err("expected regular database file".into());
    }
    Ok(File {
        path,
        #[cfg(unix)]
        id: (info.dev(), info.ino()),
    })
}

pub(in crate::host) struct Session {
    // Non-owning registration view drops before the owning cache.
    hooks: Connection,
    cache: Statements,
    host: Arc<AtomicBool>,
    file: File,
    read_only: bool,
    version: Option<i64>,
    /// When the last call returned the session.
    pub(in crate::host) since: Instant,
}

impl Session {
    fn new(file: File, read_only: bool) -> Result<Self> {
        let mut db = configured(&file.path, read_only)?;
        let host = Arc::new(AtomicBool::new(true));
        let guard = host.clone();
        db.authorizer(Some(move |ctx: AuthContext<'_>| {
            if guard.load(Ordering::Relaxed)
                && matches!(
                    ctx.action,
                    AuthAction::Transaction { .. }
                        | AuthAction::Pragma {
                            pragma_name: "schema_version",
                            pragma_value: None
                        }
                )
            {
                return Authorization::Allow;
            }
            authorize(ctx, read_only)
        }))?;
        // SAFETY: rusqlite hook setters require &mut Connection. Keep a
        // non-owning view solely for registration, never concurrent with
        // execution. The cache owns the handle for the view's whole lifetime.
        let hooks = unsafe { Connection::from_handle(db.handle())? };
        Ok(Self {
            hooks,
            cache: Statements::new(db),
            host,
            file,
            read_only,
            version: None,
            since: Instant::now(),
        })
    }

    fn descriptor_matches(&self) -> bool {
        // Also check the open descriptor against the path (including a
        // rename during open followed by restoration of the original path).
        #[cfg(unix)]
        {
            let mut moved: i32 = 0;
            // SAFETY: live exclusive handle, main database, writable int.
            let rc = unsafe {
                ffi::sqlite3_file_control(
                    self.cache.db().handle(),
                    c"main".as_ptr(),
                    ffi::SQLITE_FCNTL_HAS_MOVED,
                    (&raw mut moved).cast(),
                )
            };
            rc == ffi::SQLITE_OK && moved == 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // An idle session keeps changes in the write-ahead log. If the file
        // has moved, SQLite closes without writing them back, and the file
        // now at the path would get the log of the old one. The open
        // descriptors still belong together, so do it here.
        if self.read_only || self.descriptor_matches() {
            return;
        }
        let none = std::ptr::null_mut();
        // SAFETY: live exclusive handle, main database, no counters wanted.
        // It fails while others read, and does nothing without a log.
        unsafe {
            ffi::sqlite3_wal_checkpoint_v2(
                self.cache.db().handle(),
                c"main".as_ptr(),
                ffi::SQLITE_CHECKPOINT_TRUNCATE,
                none,
                none,
            );
        }
    }
}

/// A policy's file and its idle sessions.
#[derive(Clone, Copy)]
pub(in crate::host) struct Owner<'a> {
    pub path: &'a Path,
    pub idle: &'a Idle,
}

pub(in crate::host) struct Lease<'a> {
    owner: Owner<'a>,
    session: Option<Session>,
    reusable: bool,
}

pub(in crate::host) fn checkout<'a>(
    owner: Owner<'a>,
    read_only: bool,
    control: &Control,
) -> Result<Lease<'a>> {
    let file = identify(owner.path);
    let mut stale = Vec::new();
    let cached = {
        let mut idle = owner.idle.lock().unwrap();
        stale.extend(idle.extract_if(.., |s| {
            Some(&s.file) != file.as_ref().ok() || s.since.elapsed() > IDLE_TIME
        }));
        idle.iter()
            .position(|s| s.read_only == read_only)
            .map(|i| idle.swap_remove(i))
    };
    // Closing an old connection may perform checkpoint I/O.
    drop(stale);
    let file = file?;
    if let Some(s) = cached {
        if s.descriptor_matches() {
            return bind(owner, s, control);
        }
        // Write its log back before opening the file now at the path.
        drop(s);
    }
    fresh(owner, file, read_only, control)
}

fn fresh<'a>(
    owner: Owner<'a>,
    file: File,
    read_only: bool,
    control: &Control,
) -> Result<Lease<'a>> {
    let session = Session::new(file, read_only)?;
    if identify(owner.path)? != session.file || !session.descriptor_matches() {
        return Err("database changed during open".into());
    }
    bind(owner, session, control)
}

fn bind<'a>(owner: Owner<'a>, session: Session, control: &Control) -> Result<Lease<'a>> {
    let mut lease = Lease {
        owner,
        session: Some(session),
        reusable: false,
    };
    interruptible(&mut lease.session.as_mut().unwrap().hooks, control)?;
    Ok(lease)
}

impl Lease<'_> {
    fn begin(&self) -> Result<i64> {
        let s = self.session.as_ref().unwrap();
        let begin = if s.read_only {
            "BEGIN DEFERRED"
        } else {
            "BEGIN IMMEDIATE"
        };
        s.cache
            .db()
            .execute_batch(begin)
            .map_err(|_| "cannot start SQLite transaction")?;
        // Read the schema cookie inside the transaction's snapshot.
        Ok(s.cache
            .db()
            .query_row("PRAGMA main.schema_version", [], |row| row.get(0))?)
    }

    pub(super) fn run<T>(
        mut self,
        plan: &[String],
        params: &[Vec<Sql>],
        control: &Control,
        read: impl FnOnce(&mut Statement<'_>, &[Sql], &Control) -> Result<T>,
    ) -> Result<T> {
        let mut version = self.begin()?;
        let s = self.session.as_ref().unwrap();
        if s.version.is_some_and(|old| old != version) {
            // Clearing prepared statements alone leaves SQLite's in-memory
            // column layout stale until the first step. Roll back and close
            // before reopening, while no guest statement has yet executed.
            let owner = self.owner;
            let read_only = s.read_only;
            drop(self);
            self = identify(owner.path)
                .and_then(|file| fresh(owner, file, read_only, control))
                .map_err(|_| "cannot open approved SQLite database")?;
            version = self.begin()?;
        }
        let s = self.session.as_mut().unwrap();
        s.version = Some(version);
        s.host.store(false, Ordering::Relaxed);
        let rows = s.cache.execute(plan, params, control, read)?;
        s.host.store(true, Ordering::Relaxed);
        if control.cancelled() {
            return Err("SQL transaction cancelled".into());
        }
        s.cache
            .db()
            .execute_batch("COMMIT")
            .map_err(|_| "SQLite commit failed")?;
        self.reusable = true;
        Ok(rows)
    }

    /// Run one statement in SQLite's autocommit mode. There is no transaction
    /// around it to read the schema cookie in, but SQLite compares the cookie
    /// at the first step and prepares an outdated statement again, with the
    /// same flags and authorizer. So `run` must read column names after it.
    pub(in crate::host) fn single<T>(
        mut self,
        sql: &str,
        run: impl FnOnce(&Connection, &mut Statement<'_>) -> Result<T>,
    ) -> Result<T> {
        let s = self.session.as_mut().unwrap();
        s.host.store(false, Ordering::Relaxed);
        let result = s.cache.single(sql, run)?;
        self.reusable = true;
        Ok(result)
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        // No early returns, including on partial hook installation. A native
        // Control borrows a task's cancellation flag only until this call ends.
        let mut s = self.session.take().unwrap();
        let busy = s.hooks.busy_handler(None::<fn(i32) -> bool>);
        let progress = s.hooks.progress_handler(0, None::<fn() -> bool>);
        let commit = s.hooks.commit_hook(None::<fn() -> bool>);
        s.host.store(true, Ordering::Relaxed);
        let reset = s.cache.reset();
        let rollback =
            s.cache.db().is_autocommit() || s.cache.db().execute_batch("ROLLBACK").is_ok();
        // Temp objects and ATTACH are denied at prepare time. On platforms
        // without Unix identity checks, never retain a file handle.
        if cfg!(unix)
            && self.reusable
            && !std::thread::panicking()
            && busy.is_ok()
            && progress.is_ok()
            && commit.is_ok()
            && reset
            && rollback
            && s.cache.db().is_autocommit()
            && identify(self.owner.path).ok().as_ref() == Some(&s.file)
            && s.descriptor_matches()
            && let Ok(mut idle) = self.owner.idle.lock()
            && idle
                .iter()
                .filter(|entry| entry.read_only == s.read_only)
                .count()
                < IDLE_PER_MODE
        {
            s.since = Instant::now();
            idle.push(s);
        }
    }
}
