//! The parent's half of `"engine": "wasmtime"` (ADR 0364 section 7, ADR
//! 0365). It starts the helper with nothing but its pipes, and gives up on it
//! after the deadline. The helper limits its own memory before it reads
//! anything.
//!
//! No step can hold the caller for longer than the deadline and `GRACE`. Files,
//! types and the start of a process are left to a thread ([`within`]), the
//! pipes have threads of their own, and nobody waits for any of them to end.
//! One more thread waits for the processes that were killed.
use super::{
    Cancel, Result, decode,
    session::{Refused, Table},
    spawning::Turn,
    wire,
};
use crate::wit_schema::Schema;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak,
        atomic::{AtomicUsize, Ordering::Relaxed},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

/// How long the helper may take to report the end of a call that has to stop.
/// After that it is killed. One such time follows the deadline or the
/// cancellation of a call, and nothing extends it.
pub(super) const GRACE: Duration = Duration::from_millis(250);
/// How often a waiting call looks for a cancellation.
pub(super) const POLL: Duration = Duration::from_millis(5);
/// Components that one helper or one session remembers. A program with more,
/// or one that replaces its files, starts again.
const COMPONENTS: usize = 64;
/// Jobs of [`within`] that may run or hang at the same time in this process. A
/// program has at most this many tasks, and each waits for one job.
const WORKERS: usize = super::MAX_CALLS;

type Digest = [u8; 32];
type Frame = Vec<Vec<u8>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The helpers of one policy, which lives as long as the program runs.
#[derive(Default)]
pub struct Sessions {
    helpers: Mutex<BTreeMap<PathBuf, Arc<Session>>>,
    /// The default path, once it is known.
    installed: OnceLock<PathBuf>,
    types: Types,
    pub(super) table: Arc<Table>,
}

impl Drop for Sessions {
    fn drop(&mut self) {
        self.table.close_all();
    }
}

/// The types of each component, by the hash of its bytes.
#[derive(Clone, Default)]
pub(super) struct Types(Arc<Mutex<HashMap<Digest, Arc<Schema>>>>);

impl Types {
    pub(super) fn get(&self, bytes: &[u8]) -> Result<Arc<Schema>> {
        let digest = Sha256::digest(bytes).into();
        if let Some(schema) = lock(&self.0).get(&digest) {
            return Ok(schema.clone());
        }
        let schema = Arc::new(decode::schema(bytes)?);
        let mut known = lock(&self.0);
        if known.len() >= COMPONENTS {
            known.clear();
        }
        known.insert(digest, schema.clone());
        Ok(schema)
    }
}

pub(super) fn spawn(job: impl FnOnce() + Send + 'static) -> io::Result<()> {
    std::thread::Builder::new().spawn(job).map(drop)
}

/// Counts the jobs that have not finished.
struct Permits(AtomicUsize);

struct Permit(&'static Permits);

impl Permits {
    fn take(&'static self) -> Option<Permit> {
        let mut n = self.0.load(Relaxed);
        while n < WORKERS {
            match self.0.compare_exchange_weak(n, n + 1, Relaxed, Relaxed) {
                Ok(_) => return Some(Permit(self)),
                Err(now) => n = now,
            }
        }
        None
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        self.0.0.fetch_sub(1, Relaxed);
    }
}

/// Runs a job that may block on a thread of its own. The caller leaves at the
/// deadline or the cancellation. A result that comes later is dropped, and a
/// helper that starts too late is killed by that. A job that hangs keeps its
/// permit, so calls that hang again and again end in an error.
pub(super) fn within<T: Send + 'static>(
    control: &dyn Cancel,
    deadline: Instant,
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    static PERMITS: Permits = Permits(AtomicUsize::new(0));
    within_permits(&PERMITS, control, deadline, job)
}

fn within_permits<T: Send + 'static>(
    permits: &'static Permits,
    control: &dyn Cancel,
    deadline: Instant,
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    stopped(control, deadline)?;
    let permit = permits
        .take()
        .ok_or_else(|| format!("too many WIT calls are still starting (limit {WORKERS})"))?;
    let (send, done) = channel();
    spawn(move || {
        let result = job().map_err(|e| e.to_string());
        // The caller may start its next job as soon as it has the result.
        drop(permit);
        let _ = send.send(result);
    })
    .map_err(|e| format!("cannot start a thread for a WIT call: {e}"))?;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let result = done.recv_timeout(left.min(POLL));
        stopped(control, deadline)?;
        match result {
            Ok(result) => return Ok(result?),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("WIT call failed to start".into()),
        }
    }
}

/// One helper process at a time, and one call at a time in it.
#[derive(Default)]
struct Session {
    slot: Mutex<Slot>,
    freed: Condvar,
}

#[derive(Default)]
struct Slot {
    busy: bool,
    helper: Option<Helper>,
}

pub(super) struct Request<'a> {
    /// An absolute path. By default the helper is beside this program.
    pub helper: Option<&'a Path>,
    pub component: &'a [u8],
    /// Every export that the policy grants.
    pub exports: &'a [String],
    pub export: &'a str,
    pub args: &'a [u8],
    pub limits: wire::Limits,
    pub fuel: u64,
}

/// What a session starts with. The fields are those of a [`Request`].
pub(super) struct Start<'a> {
    pub helper: Option<&'a Path>,
    pub component: &'a [u8],
    pub exports: &'a [String],
    pub limits: wire::Limits,
    pub fuel: u64,
    pub max_resources: u32,
}

/// The fields of `load` after the number of the component.
struct Loading<'a> {
    exports: &'a str,
    limits: [[u8; 8]; 3],
    component: &'a [u8],
}

/// `shiki-component-helper` beside this program. `PATH` is never searched.
fn installed() -> Result<PathBuf> {
    let name = format!("shiki-component-helper{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

/// Ends its session, if the sessions still exist.
pub struct Owner {
    pub(super) table: Weak<Table>,
    pub(super) session: i64,
}

impl Owner {
    /// Something else owns the session from here.
    pub fn forget(mut self) {
        self.table = Weak::new();
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(table) = self.table.upgrade() {
            table.release(self.session);
        }
    }
}

impl Sessions {
    /// The scope of the variable that owns this session ends. This needs no
    /// grant, does not wait, and ignores a session that is closed.
    pub fn release(&self, session: i64) {
        self.table.release(session);
    }

    /// The same when the result is dropped.
    pub fn owner(&self, session: i64) -> Owner {
        Owner {
            table: Arc::downgrade(&self.table),
            session,
        }
    }

    pub(super) fn types(&self) -> Types {
        self.types.clone()
    }

    fn path(
        &self,
        helper: Option<&Path>,
        control: &dyn Cancel,
        deadline: Instant,
    ) -> Result<PathBuf> {
        Ok(match helper {
            Some(path) => path.to_owned(),
            None => match self.installed.get() {
                Some(path) => path.clone(),
                None => {
                    let path = within(control, deadline, installed)?;
                    self.installed.get_or_init(|| path).clone()
                }
            },
        })
    }

    /// A new helper with an instance for a session.
    pub(super) fn open(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        start: &Start<'_>,
    ) -> Result<Helper> {
        let path = self.path(start.helper, control, deadline)?;
        let program = path.clone();
        let mut helper = within(control, deadline, move || Helper::start(&program))?;
        helper.greet(&path, control, deadline)?;
        let grant = Loading {
            exports: &start.exports.join("\n"),
            limits: start.limits.fields(),
            component: start.component,
        };
        let id = helper.load([0; 32], &grant, control, deadline)?;
        let limit = u64::from(start.max_resources).to_le_bytes();
        let open = [b"open", &id.to_le_bytes()[..]];
        helper.request(&open, deadline, start.fuel, &[&limit]);
        helper.finish(control, deadline)?;
        Ok(helper)
    }

    /// The deadline covers the whole request: the wait for another call, the
    /// start of the helper, compilation, the writes to the pipe and the call.
    pub(super) fn call(
        &self,
        control: &dyn Cancel,
        deadline: Instant,
        request: &Request<'_>,
    ) -> Result<Vec<u8>> {
        let path = self.path(request.helper, control, deadline)?;
        let session = lock(&self.helpers).entry(path.clone()).or_default().clone();
        let mut lease = session.lease(control, deadline)?;
        lease.call(&path, control, deadline, request)
    }
}

impl Drop for Session {
    /// The program ends. Its helper should be gone by then, but a system that
    /// takes long for that must not hold up the program.
    fn drop(&mut self) {
        let slot = self.slot.get_mut().unwrap_or_else(PoisonError::into_inner);
        if let Some(helper) = &mut slot.helper {
            helper.process.finish();
        }
    }
}

impl Session {
    fn lease(&self, control: &dyn Cancel, deadline: Instant) -> Result<Lease<'_>> {
        let mut slot = lock(&self.slot);
        loop {
            stopped(control, deadline)?;
            if !slot.busy {
                slot.busy = true;
                return Ok(Lease {
                    session: self,
                    helper: slot.helper.take(),
                });
            }
            slot = self
                .freed
                .wait_timeout(slot, POLL)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }
}

pub(super) fn stopped(control: &dyn Cancel, deadline: Instant) -> Result<()> {
    if control.cancelled().is_some() {
        Err(wire::CANCELLED.into())
    } else if Instant::now() >= deadline {
        Err(wire::TIMEOUT.into())
    } else {
        Ok(())
    }
}

/// The whole reply to `hello`. A helper has to enforce a memory limit, and
/// says which.
fn greeting(reply: &[Vec<u8>]) -> Result<()> {
    let limit = match reply {
        [protocol, engine, limit]
            if protocol == wire::PROTOCOL.as_bytes() && engine == wire::ENGINE.as_bytes() =>
        {
            limit.as_slice().try_into().map(u64::from_le_bytes).ok()
        }
        _ => None,
    };
    match limit {
        None => Err("is not a WIT component helper for this version of shiki".into()),
        Some(1..=MEMORY) => Ok(()),
        Some(n) => Err(format!(
            "does not limit its memory to {MEMORY} bytes. It reports {n}, where 0 means no limit"
        )
        .into()),
    }
}

const MEMORY: u64 = wire::MEMORY as u64;

/// The right to use the helper. A helper that broke is not returned.
struct Lease<'a> {
    session: &'a Session,
    helper: Option<Helper>,
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let helper = self.helper.take().filter(|h| h.usable);
        let mut slot = lock(&self.session.slot);
        slot.helper = helper;
        slot.busy = false;
        drop(slot);
        self.session.freed.notify_one();
    }
}

impl Lease<'_> {
    fn call(
        &mut self,
        path: &Path,
        control: &dyn Cancel,
        deadline: Instant,
        request: &Request<'_>,
    ) -> Result<Vec<u8>> {
        let exports = request.exports.join("\n");
        let grant = Loading {
            exports: &exports,
            limits: request.limits.fields(),
            component: request.component,
        };
        // Two entries of a policy can have the same file and other limits.
        let mut hash = Sha256::new();
        hash.update(grant.limits.as_flattened());
        hash.update((exports.len() as u64).to_le_bytes());
        hash.update(&exports);
        hash.update(request.component);
        let digest: Digest = hash.finalize().into();
        // A helper that ended between two calls is replaced as well.
        let current = self
            .helper
            .take()
            .and_then(Helper::if_alive)
            .filter(|h| h.loaded.contains_key(&digest) || h.loaded.len() < COMPONENTS);
        let helper = match current {
            Some(helper) => helper,
            None => {
                let path = path.to_owned();
                within(control, deadline, move || Helper::start(&path))?
            }
        };
        let helper = self.helper.insert(helper);
        helper.greet(path, control, deadline)?;
        let id = helper.load(digest, &grant, control, deadline)?;
        stopped(control, deadline)?;
        let rest = [request.export.as_bytes(), request.args];
        helper.request(&[b"call", &id.to_le_bytes()], deadline, request.fuel, &rest);
        match <[Vec<u8>; 1]>::try_from(helper.finish(control, deadline)?) {
            Ok([value]) => Ok(value),
            Err(_) => {
                helper.kill();
                Err("malformed reply from the WIT component helper".into())
            }
        }
    }
}

/// Waits for killed processes, so that none stays a zombie. All helpers share
/// the thread. It runs before the first of them, because a kill must not
/// depend on a new thread.
fn reaper() -> io::Result<Sender<Child>> {
    static REAPER: Mutex<Option<Sender<Child>>> = Mutex::new(None);
    let mut reaper = lock(&REAPER);
    if let Some(send) = &*reaper {
        return Ok(send.clone());
    }
    let (send, killed) = channel::<Child>();
    spawn(move || {
        let mut children = Vec::new();
        // One that takes long does not hold up the others.
        loop {
            let next = if children.is_empty() {
                killed.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                killed.recv_timeout(POLL)
            };
            match next {
                Ok(child) => children.push(child),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            children.retain_mut(|child| matches!(child.try_wait(), Ok(None)));
        }
    })?;
    Ok(reaper.insert(send).clone())
}

/// Owns a process from its start. Every way out kills and reaps it.
struct Process {
    /// `None` after the kill.
    child: Option<Child>,
    reaper: Sender<Child>,
}

impl Process {
    fn start(command: &mut Command) -> io::Result<Self> {
        let reaper = reaper()?;
        let turn = Turn::wait();
        let child = command.spawn();
        drop(turn);
        Ok(Self {
            child: Some(child?),
            reaper,
        })
    }

    fn wait(&mut self, limit: Instant) -> Option<ExitStatus> {
        wait(self.child.as_mut()?, limit)
    }

    /// Does not wait for the end of the process.
    fn kill(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        let _ = child.kill();
        if matches!(child.try_wait(), Ok(None))
            && let Err(back) = self.reaper.send(child)
        {
            // The reaper never ends, so this is only a precaution.
            let mut child = back.0;
            wait(&mut child, Instant::now() + GRACE);
        }
    }

    fn finish(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
        self.wait(Instant::now() + GRACE);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

fn wait(child: &mut Child, limit: Instant) -> Option<ExitStatus> {
    loop {
        match child.try_wait() {
            Ok(None) if Instant::now() < limit => std::thread::sleep(POLL),
            status => return status.ok().flatten(),
        }
    }
}

/// A write to a helper that ended raises SIGPIPE, and a native program has the
/// default action for it, which ends the program. This thread does nothing
/// else than write to the helper. A blocked signal stays pending in the thread
/// that caused it and goes away with it, so the action for the process, which
/// `Process.spawn` changes as well, stays as it is.
#[cfg(unix)]
fn block_pipe_signal() {
    // SAFETY: the set is a local that `sigemptyset` initializes. The mask is
    // that of this thread only.
    unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        libc::sigaddset(&mut set, libc::SIGPIPE);
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
    }
}

/// macOS sends SIGPIPE to the process and not to the thread, but it can be
/// turned off for one descriptor.
#[cfg(target_vendor = "apple")]
fn no_signal(pipe: &std::process::ChildStdin) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    // SAFETY: the descriptor is open, and the command takes one int.
    match unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETNOSIGPIPE, 1) } {
        -1 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

type Job = Box<dyn FnOnce() + Send>;

pub(super) struct Helper {
    process: Process,
    /// Frames for the thread that writes. A helper that does not read cannot
    /// block the caller then.
    requests: Option<Sender<Vec<u8>>>,
    replies: Receiver<(Instant, Frame)>,
    errors: Arc<Mutex<Vec<u8>>>,
    /// Disconnected when all of `errors` has arrived.
    errors_end: Receiver<()>,
    greeted: bool,
    usable: bool,
    loaded: HashMap<Digest, u64>,
    calls: u64,
}

impl Helper {
    fn start(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Err(format!("WIT component helper not found: {}", path.display()).into());
        }
        let mut command = Command::new(path);
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // The directory of the program could not be deleted otherwise.
        if let Some(dir) = path.parent() {
            command.current_dir(dir);
        }
        Process::start(&mut command)
            .and_then(|process| Self::connect(process, spawn))
            .map_err(|e| {
                format!("cannot start WIT component helper {}: {e}", path.display()).into()
            })
    }

    /// An error ends the process, and with it the threads that already run.
    fn connect(
        mut process: Process,
        mut spawn: impl FnMut(Job) -> io::Result<()>,
    ) -> io::Result<Self> {
        let child = process.child.as_mut().expect("just started");
        let mut input = child.stdin.take().expect("piped");
        let mut output = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        #[cfg(target_vendor = "apple")]
        no_signal(&input)?;
        let (requests, frames) = channel::<Vec<u8>>();
        let (send, replies) = channel();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let kept = errors.clone();
        let (errors_open, errors_end) = channel::<()>();
        // All three end when their pipe closes. That is usually the end of the
        // process, but a process that it started can keep the pipes open. So
        // nothing waits for these threads.
        spawn(Box::new(move || {
            #[cfg(unix)]
            block_pipe_signal();
            for frame in frames {
                // The missing reply reports a failed write.
                if wire::write(&mut input, &frame).is_err() {
                    return;
                }
            }
        }))?;
        spawn(Box::new(move || {
            while let Ok(Some(reply)) = wire::read(&mut output) {
                if send.send((Instant::now(), reply)).is_err() {
                    return;
                }
            }
        }))?;
        spawn(Box::new(move || {
            let _open = errors_open;
            let mut chunk = [0; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                let mut kept = lock(&kept);
                let room = 1024 - kept.len();
                kept.extend(&chunk[..n.min(room)]);
            }
        }))?;
        Ok(Self {
            process,
            requests: Some(requests),
            replies,
            errors,
            errors_end,
            greeted: false,
            usable: true,
            loaded: HashMap::new(),
            calls: 0,
        })
    }

    fn greet(&mut self, path: &Path, control: &dyn Cancel, deadline: Instant) -> Result<()> {
        if self.greeted {
            return Ok(());
        }
        self.send(&[b"hello"]);
        let (reply, stop) = self.receive(None, control, deadline)?;
        if let Err(why) = reply.and_then(|reply| greeting(&reply)) {
            self.kill();
            return Err(format!("{} {why}", path.display()).into());
        }
        self.greeted = true;
        stop
    }

    /// The number of the component, which it may know already.
    fn load(
        &mut self,
        digest: Digest,
        grant: &Loading<'_>,
        control: &dyn Cancel,
        deadline: Instant,
    ) -> Result<u64> {
        if let Some(id) = self.loaded.get(&digest) {
            return Ok(*id);
        }
        let id = self.loaded.len() as u64;
        let [memory, transfer, module] = &grant.limits;
        self.send(&[
            b"load",
            &id.to_le_bytes(),
            grant.exports.as_bytes(),
            memory,
            transfer,
            module,
            grant.component,
        ]);
        let (reply, stop) = self.receive(None, control, deadline)?;
        if reply.is_ok() {
            self.loaded.insert(digest, id);
        }
        stop?;
        reply?;
        Ok(id)
    }

    /// Everything that runs guest code has the number of the call, the fuel
    /// and the time left between the first fields and the rest.
    fn request(&mut self, first: &[&[u8]], deadline: Instant, fuel: u64, rest: &[&[u8]]) {
        self.calls += 1;
        let left = deadline.saturating_duration_since(Instant::now());
        let (call, fuel) = (self.calls.to_le_bytes(), fuel.to_le_bytes());
        let left = (left.as_micros() as u64).to_le_bytes();
        self.send(&[first, &[&call, &fuel, &left], rest].concat());
    }

    /// The reply to the last `request`. One that arrives too late is dropped.
    pub fn finish(&mut self, control: &dyn Cancel, deadline: Instant) -> Result<Frame> {
        let (reply, stop) = self.receive(Some(self.calls), control, deadline)?;
        stop?;
        reply
    }

    /// The same for the operations of a session.
    pub fn begin(&mut self, op: &[u8], deadline: Instant, fuel: u64, rest: &[&[u8]]) {
        self.request(&[op], deadline, fuel, rest);
    }

    pub fn step(
        &mut self,
        op: &[u8],
        control: &dyn Cancel,
        deadline: Instant,
        fuel: u64,
        rest: &[&[u8]],
    ) -> Result<Frame> {
        // Nothing has happened to the session then.
        stopped(control, deadline).map_err(|e| Refused(e.to_string()))?;
        self.begin(op, deadline, fuel, rest);
        self.finish(control, deadline)
    }

    pub fn usable(&self) -> bool {
        self.usable
    }

    fn if_alive(mut self) -> Option<Self> {
        let running = matches!(
            self.process.child.as_mut().map(Child::try_wait),
            Some(Ok(None))
        );
        (self.usable && running).then_some(self)
    }

    fn send(&self, fields: &[&[u8]]) {
        if let Some(requests) = &self.requests {
            let _ = requests.send(wire::frame(fields));
        }
    }

    /// The next reply, and whether the request had to stop. The helper is
    /// killed if it says nothing until the deadline or the cancellation and
    /// `GRACE` after it.
    #[allow(clippy::type_complexity)]
    fn receive(
        &mut self,
        call: Option<u64>,
        control: &dyn Cancel,
        deadline: Instant,
    ) -> Result<(Result<Frame>, Result<()>)> {
        let mut stop: Option<(Instant, &str)> = None;
        loop {
            let now = Instant::now();
            if stop.is_none() {
                // The earlier of the two counts, whichever this thread sees first.
                if let Some(at) = control.cancelled().filter(|&at| at <= deadline) {
                    stop = Some((at, wire::CANCELLED));
                    if let Some(call) = call {
                        self.send(&[b"cancel", &call.to_le_bytes()]);
                    }
                } else if now >= deadline {
                    // The helper has the deadline of a call and stops itself.
                    stop = Some((deadline, wire::TIMEOUT));
                }
            }
            let until = match stop {
                Some((at, _)) => at + GRACE,
                None => deadline.min(now + POLL),
            };
            match self
                .replies
                .recv_timeout(until.saturating_duration_since(now))
            {
                Ok((arrived, reply)) => {
                    let stop = match stop {
                        Some((_, why)) => Err(why.into()),
                        None if control.cancelled().is_some() => Err(wire::CANCELLED.into()),
                        None if arrived > deadline => Err(wire::TIMEOUT.into()),
                        None => Ok(()),
                    };
                    return Ok((self.parse(reply), stop));
                }
                Err(RecvTimeoutError::Timeout) => {
                    if let Some((at, why)) = stop
                        && Instant::now() >= at + GRACE
                    {
                        self.kill();
                        return Err(why.into());
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let message = self.ended(stop.map_or(deadline, |(at, _)| at) + GRACE);
                    return Err(stop.map_or(message, |(_, why)| why.to_owned()).into());
                }
            }
        }
    }

    fn parse(&mut self, mut reply: Frame) -> Result<Frame> {
        match reply.first().map(Vec::as_slice) {
            Some(b"ok") => {
                reply.remove(0);
                Ok(reply)
            }
            Some(b"err") if reply.len() == 3 && reply[1] == wire::REFUSED.as_bytes() => {
                Err(Refused(String::from_utf8_lossy(&reply[2]).into_owned()).into())
            }
            Some(b"err") if reply.len() == 3 => {
                Err(String::from_utf8_lossy(&reply[2]).into_owned().into())
            }
            _ => {
                self.kill();
                Err("malformed reply from the WIT component helper".into())
            }
        }
    }

    /// The output closed. Say why, with what the helper wrote to stderr. One
    /// that ends by itself keeps its own exit status, but it has to do so
    /// before `kill_at`.
    fn ended(&mut self, kill_at: Instant) -> String {
        let limit = kill_at.min(Instant::now() + GRACE);
        let status = self.process.wait(limit);
        self.kill();
        let left = limit.saturating_duration_since(Instant::now());
        let _ = self.errors_end.recv_timeout(left);
        let status = status.map_or("it closed its output".into(), |s| s.to_string());
        let errors = lock(&self.errors);
        let errors = String::from_utf8_lossy(&errors);
        match errors.trim() {
            "" => format!("WIT component helper ended: {status}"),
            text => format!("WIT component helper ended: {status}: {text}"),
        }
    }

    /// Does not wait for the end of the process.
    fn kill(&mut self) {
        self.usable = false;
        self.requests = None;
        self.process.kill();
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    fn after(ms: u64) -> Instant {
        Instant::now() + Duration::from_millis(ms)
    }

    #[test]
    fn a_greeting_has_every_field_and_a_limit() {
        let reply = |limit: u64| {
            vec![
                wire::PROTOCOL.into(),
                wire::ENGINE.into(),
                limit.to_le_bytes().to_vec(),
            ]
        };
        for limit in [1, 100 << 20, MEMORY] {
            greeting(&reply(limit)).unwrap();
        }
        for limit in [0, MEMORY + 1, u64::MAX] {
            let e = greeting(&reply(limit)).unwrap_err().to_string();
            assert!(e.contains(&format!("It reports {limit},")), "{e}");
        }
        let changed = |i: usize, field: &[u8]| {
            let mut reply = reply(MEMORY);
            reply[i] = field.into();
            reply
        };
        for bad in [
            vec![],
            reply(MEMORY)[..1].to_vec(),
            reply(MEMORY)[..2].to_vec(),
            [reply(MEMORY), vec![vec![]]].concat(),
            changed(0, b"shiki-component-helper/0"),
            changed(1, b"wasmtime/52.0.0"),
            changed(1, b""),
            changed(2, &MEMORY.to_le_bytes()[..7]),
            changed(2, &[1; 9]),
        ] {
            let e = greeting(&bad).unwrap_err().to_string();
            assert!(e.starts_with("is not a WIT component helper"), "{e}");
        }
    }

    /// Something that waits for its input, as an idle helper does.
    fn idle() -> Process {
        let path = if cfg!(windows) {
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32\\sort.exe")
        } else {
            "/bin/cat".into()
        };
        let mut command = Command::new(path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        Process::start(&mut command).unwrap()
    }

    pub fn connected() -> Helper {
        Helper::connect(idle(), spawn).unwrap()
    }

    fn pid_of(process: &Process) -> u32 {
        process.child.as_ref().unwrap().id()
    }

    pub fn pid(helper: &Helper) -> u32 {
        pid_of(&helper.process)
    }

    pub fn running(pid: u32) -> bool {
        let out = if cfg!(windows) {
            Command::new("tasklist")
                .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
                .output()
        } else {
            Command::new("ps").args(["-p", &pid.to_string()]).output()
        };
        String::from_utf8_lossy(&out.unwrap().stdout).contains(&pid.to_string())
    }

    /// A zombie still counts as running, so this shows that it was reaped.
    pub fn gone(pid: u32) {
        let limit = after(10_000);
        while running(pid) {
            assert!(Instant::now() < limit, "process {pid} still runs");
            std::thread::sleep(POLL);
        }
    }

    /// The job is still busy when the caller leaves. The helper that it then
    /// starts is killed, although nobody waits for it.
    #[test]
    fn a_helper_that_starts_too_late_is_killed() {
        for (ms, why) in [(500, wire::TIMEOUT), (60_000, wire::CANCELLED)] {
            let control = Arc::new(OnceLock::new());
            let stop = control.clone();
            let (begin, began) = channel::<()>();
            std::thread::spawn(move || {
                began.recv().unwrap();
                if why == wire::CANCELLED {
                    stop.set(Instant::now()).unwrap();
                }
            });
            let (open, gate) = channel::<()>();
            let (send, started) = channel();
            let start = Instant::now();
            let result = within(&*control, after(ms), move || {
                begin.send(()).unwrap();
                gate.recv().unwrap();
                let helper = connected();
                let pid = pid(&helper);
                send.send((pid, running(pid))).unwrap();
                Ok(helper)
            });
            assert_eq!(result.err().unwrap().to_string(), why);
            assert!(start.elapsed() < Duration::from_secs(5));
            open.send(()).unwrap();
            let (pid, ran) = started.recv().unwrap();
            assert!(ran);
            gone(pid);
        }
    }

    #[test]
    fn within_passes_results_and_errors_on() {
        let control = OnceLock::new();
        assert_eq!(within(&control, after(60_000), || Ok(1)).unwrap(), 1);
        let e = within::<()>(&control, after(60_000), || Err("no".into())).unwrap_err();
        assert_eq!(e.to_string(), "no");
        // Nothing starts after the deadline.
        let e = within::<()>(&control, Instant::now(), || unreachable!()).unwrap_err();
        assert_eq!(e.to_string(), wire::TIMEOUT);
    }

    /// Jobs that hang use up the permits. Then calls fail at once and start no
    /// thread, until a job ends, whether or not anybody waits for it.
    #[test]
    fn hanging_jobs_are_limited() {
        static PERMITS: Permits = Permits(AtomicUsize::new(0));
        let control = OnceLock::new();
        let mut gates = Vec::new();
        for _ in 0..WORKERS {
            let (open, gate) = channel::<()>();
            gates.push(open);
            let e = within_permits(&PERMITS, &control, after(20), move || {
                let _ = gate.recv();
                Ok(())
            });
            assert_eq!(e.unwrap_err().to_string(), wire::TIMEOUT);
        }
        let refused = || {
            let start = Instant::now();
            let e = within_permits::<()>(&PERMITS, &control, after(60_000), || unreachable!());
            assert_eq!(
                e.unwrap_err().to_string(),
                format!("too many WIT calls are still starting (limit {WORKERS})")
            );
            assert!(start.elapsed() < Duration::from_secs(5));
        };
        refused();
        let released = |held: usize| {
            let limit = after(10_000);
            while PERMITS.0.load(Relaxed) > held {
                assert!(Instant::now() < limit, "a permit was not released");
                std::thread::sleep(POLL);
            }
        };
        gates.pop();
        released(WORKERS - 1);
        // One permit is enough for any number of calls in turn. The result
        // never arrives before the release.
        for i in 0..100 {
            let result = within_permits(&PERMITS, &control, after(60_000), move || Ok(i));
            assert_eq!(result.unwrap(), i);
        }
        // A panic releases it as well.
        let e = within_permits::<()>(&PERMITS, &control, after(60_000), || panic!("on purpose"));
        assert_eq!(e.unwrap_err().to_string(), "WIT call failed to start");
        released(WORKERS - 1);
        drop(gates);
        released(0);
    }

    /// No thread for one of the pipes: the process must not stay.
    #[test]
    fn a_missing_pipe_thread_ends_the_process() {
        for working in 0..3 {
            let process = idle();
            let pid = pid_of(&process);
            assert!(running(pid));
            let mut left = working;
            let result = Helper::connect(process, |job| {
                if left == 0 {
                    return Err(io::Error::other("no thread"));
                }
                left -= 1;
                spawn(job)
            });
            assert_eq!(result.err().unwrap().to_string(), "no thread");
            gone(pid);
        }
    }

    #[test]
    fn killed_processes_are_reaped() {
        // All at once, through the shared thread.
        let processes: Vec<_> = (0..4).map(|_| idle()).collect();
        let pids: Vec<_> = processes.iter().map(pid_of).collect();
        drop(processes);
        pids.into_iter().for_each(gone);
        // And without it.
        let mut process = idle();
        process.reaper = channel().0;
        let pid = pid_of(&process);
        drop(process);
        gone(pid);
    }

    /// The time to stop begins with the request. A thread that sees it late
    /// does not give the helper more.
    #[test]
    fn the_time_to_stop_begins_with_the_cancellation() {
        for (ago, left) in [(250, 0), (150, 100), (0, 250)] {
            let mut helper = connected();
            let pid = pid(&helper);
            let control = OnceLock::new();
            let ago = Duration::from_millis(ago);
            control
                .set(Instant::now().checked_sub(ago).unwrap())
                .unwrap();
            let start = Instant::now();
            // `cat` would send a request to cancel back as a reply.
            let e = helper.receive(None, &control, after(60_000));
            let took = start.elapsed();
            assert_eq!(e.err().unwrap().to_string(), wire::CANCELLED);
            assert!(
                took >= Duration::from_millis(left).saturating_sub(POLL),
                "{took:?}"
            );
            assert!(took < Duration::from_millis(left + 90), "{left}: {took:?}");
            gone(pid);
        }
    }

    /// The default action for SIGPIPE would end this process.
    #[cfg(unix)]
    #[test]
    fn a_helper_that_stops_reading_does_not_end_the_program() {
        // SAFETY: no other thread changes the action. It is what a program
        // with a C `main` starts with.
        let previous = unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
        // It never reads, so the thread is inside `write_all` at the kill.
        let mut command = Command::new("/bin/sleep");
        command
            .arg("60")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let (ended, end) = channel::<()>();
        let mut first = Some(ended);
        let mut helper = Helper::connect(Process::start(&mut command).unwrap(), |job| {
            let ended = first.take();
            spawn(move || {
                job();
                drop(ended);
            })
        })
        .unwrap();
        helper.send(&[b"load", &vec![0; 1 << 20]]);
        std::thread::sleep(Duration::from_millis(100));
        assert!(matches!(
            end.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        ));
        helper.kill();
        let end = end.recv_timeout(Duration::from_secs(10));
        assert_eq!(end, Err(RecvTimeoutError::Disconnected));
        // SAFETY: as above.
        unsafe { libc::signal(libc::SIGPIPE, previous) };
    }

    /// The end of the output does not start a new period.
    #[test]
    fn one_time_limits_the_wait_for_an_end() {
        let mut helper = connected();
        let pid = pid(&helper);
        let start = Instant::now();
        let message = helper.ended(start);
        assert!(start.elapsed() < GRACE, "{:?}", start.elapsed());
        assert_eq!(message, "WIT component helper ended: it closed its output");
        gone(pid);
    }
}
