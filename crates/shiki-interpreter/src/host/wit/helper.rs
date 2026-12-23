//! The parent's half of `"engine": "wasmtime"` (ADR 0364 section 7, ADR
//! 0365). It starts the helper with nothing but its pipes, and gives up on it
//! after the deadline. The helper limits its own memory before it reads
//! anything.
//!
//! No step can hold the caller for longer than the deadline and `GRACE`. Files,
//! types and the start of a process are left to a thread ([`within`]), the
//! pipes have threads of their own, and nobody waits for any of them to end.
use super::{Control, Result, decode, wire};
use crate::wit_schema::Schema;
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::{Duration, Instant},
};

/// How long the helper may take to report the end of a call that has to stop.
/// After that it is killed. One such time follows the deadline or the
/// cancellation of a call, and nothing extends it.
const GRACE: Duration = Duration::from_millis(250);
/// How often a waiting call looks for a cancellation.
const POLL: Duration = Duration::from_millis(5);
/// Components that one helper or one session remembers. A program with more,
/// or one that replaces its files, starts again.
const COMPONENTS: usize = 64;

type Digest = [u8; 32];
type Frame = Vec<Vec<u8>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The helpers of one policy, which lives as long as the program runs.
#[derive(Default)]
pub(in crate::host) struct Sessions {
    helpers: Mutex<BTreeMap<PathBuf, Arc<Session>>>,
    types: Types,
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

/// Runs a job that may block on a thread of its own. The caller leaves at the
/// deadline or the cancellation. A result that comes later is dropped, and a
/// helper that starts too late is killed by that.
pub(super) fn within<T: Send + 'static>(
    control: &Control,
    deadline: Instant,
    job: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    stopped(control, deadline)?;
    let (send, done) = channel();
    std::thread::Builder::new().spawn(move || {
        let _ = send.send(job().map_err(|e| e.to_string()));
    })?;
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
    pub fuel: u64,
}

/// `shiki-component-helper` beside this program. `PATH` is never searched.
fn installed() -> Result<PathBuf> {
    let name = format!("shiki-component-helper{}", std::env::consts::EXE_SUFFIX);
    Ok(std::env::current_exe()?.with_file_name(name))
}

impl Sessions {
    pub(super) fn types(&self) -> Types {
        self.types.clone()
    }

    /// The deadline covers the whole request: the wait for another call, the
    /// start of the helper, compilation, the writes to the pipe and the call.
    pub(super) fn call(
        &self,
        control: &Control,
        deadline: Instant,
        request: &Request<'_>,
    ) -> Result<Vec<u8>> {
        let path = match request.helper {
            Some(path) => path.to_owned(),
            None => installed()?,
        };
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
            helper.finish();
        }
    }
}

impl Session {
    fn lease(&self, control: &Control, deadline: Instant) -> Result<Lease<'_>> {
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

fn stopped(control: &Control, deadline: Instant) -> Result<()> {
    if control.cancelled() {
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
        control: &Control,
        deadline: Instant,
        request: &Request<'_>,
    ) -> Result<Vec<u8>> {
        let exports = request.exports.join("\n");
        let mut hash = Sha256::new();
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
        if !helper.greeted {
            helper.send(&[b"hello"]);
            let (reply, stop) = helper.receive(None, control, deadline)?;
            if let Err(why) = reply.and_then(|reply| greeting(&reply)) {
                helper.kill();
                return Err(format!("{} {why}", path.display()).into());
            }
            helper.greeted = true;
            stop?;
        }
        let id = match helper.loaded.get(&digest) {
            Some(id) => *id,
            None => {
                let id = helper.loaded.len() as u64;
                helper.send(&[
                    b"load",
                    &id.to_le_bytes(),
                    exports.as_bytes(),
                    request.component,
                ]);
                let (reply, stop) = helper.receive(None, control, deadline)?;
                if reply.is_ok() {
                    helper.loaded.insert(digest, id);
                }
                stop?;
                reply?;
                id
            }
        };
        stopped(control, deadline)?;
        helper.calls += 1;
        let call = helper.calls;
        let left = deadline.saturating_duration_since(Instant::now());
        helper.send(&[
            b"call",
            &id.to_le_bytes(),
            &call.to_le_bytes(),
            &request.fuel.to_le_bytes(),
            &(left.as_micros() as u64).to_le_bytes(),
            request.export.as_bytes(),
            request.args,
        ]);
        let (reply, stop) = helper.receive(Some(call), control, deadline)?;
        // A result that arrives too late is dropped.
        stop?;
        match <[Vec<u8>; 1]>::try_from(reply?) {
            Ok([value]) => Ok(value),
            Err(_) => {
                helper.kill();
                Err("malformed reply from the WIT component helper".into())
            }
        }
    }
}

struct Helper {
    /// `None` after the kill. A thread then waits for the end.
    child: Option<Child>,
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
        let mut child = command
            .spawn()
            .map_err(|e| format!("cannot start WIT component helper {}: {e}", path.display()))?;
        let mut input = child.stdin.take().expect("piped");
        let mut output = child.stdout.take().expect("piped");
        let mut stderr = child.stderr.take().expect("piped");
        let (requests, frames) = channel::<Vec<u8>>();
        let (send, replies) = channel();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let kept = errors.clone();
        let (errors_open, errors_end) = channel::<()>();
        // All three end when their pipe closes. That is usually the end of the
        // process, but a process that it started can keep the pipes open. So
        // nothing waits for these threads.
        std::thread::spawn(move || {
            for frame in frames {
                // The missing reply reports a failed write.
                if wire::write(&mut input, &frame).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            while let Ok(Some(reply)) = wire::read(&mut output) {
                if send.send((Instant::now(), reply)).is_err() {
                    return;
                }
            }
        });
        std::thread::spawn(move || {
            let _open = errors_open;
            let mut chunk = [0; 1024];
            while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                let mut kept = lock(&kept);
                let room = 1024 - kept.len();
                kept.extend(&chunk[..n.min(room)]);
            }
        });
        Ok(Self {
            child: Some(child),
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

    fn if_alive(mut self) -> Option<Self> {
        let running = matches!(self.child.as_mut().map(Child::try_wait), Some(Ok(None)));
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
        control: &Control,
        deadline: Instant,
    ) -> Result<(Result<Frame>, Result<()>)> {
        let mut stop: Option<(Instant, &str)> = None;
        loop {
            let now = Instant::now();
            if stop.is_none() {
                if control.cancelled() {
                    stop = Some((now, wire::CANCELLED));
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
                        None if control.cancelled() => Err(wire::CANCELLED.into()),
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
        let status = self.wait(limit);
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

    fn wait(&mut self, limit: Instant) -> Option<ExitStatus> {
        loop {
            match self.child.as_mut()?.try_wait() {
                Ok(None) if Instant::now() < limit => std::thread::sleep(POLL),
                status => return status.ok().flatten(),
            }
        }
    }

    /// Does not wait for the end of the process.
    fn kill(&mut self) {
        self.usable = false;
        self.requests = None;
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            if matches!(child.try_wait(), Ok(None)) {
                let _ = std::thread::Builder::new().spawn(move || child.wait());
            }
        }
    }

    fn finish(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
        }
        self.wait(Instant::now() + GRACE);
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        self.kill();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::OnceLock;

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
    fn idle() -> Helper {
        let path = if cfg!(windows) {
            Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32\\sort.exe")
        } else {
            "/bin/cat".into()
        };
        Helper::start(&path).unwrap()
    }

    fn running(pid: u32) -> bool {
        let out = if cfg!(windows) {
            Command::new("tasklist")
                .args(["/NH", "/FO", "CSV", "/FI", &format!("PID eq {pid}")])
                .output()
        } else {
            Command::new("ps").args(["-p", &pid.to_string()]).output()
        };
        String::from_utf8_lossy(&out.unwrap().stdout).contains(&pid.to_string())
    }

    fn gone(pid: u32) {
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
            let stop = Arc::new(OnceLock::new());
            let mut control = Control::default();
            control.groups.push((stop.clone(), 1));
            let (begin, began) = channel::<()>();
            std::thread::spawn(move || {
                began.recv().unwrap();
                if why == wire::CANCELLED {
                    stop.set(Instant::now()).unwrap();
                }
            });
            let (open, gate) = channel::<()>();
            let (send, pid) = channel();
            let start = Instant::now();
            let result = within(&control, after(ms), move || {
                begin.send(()).unwrap();
                gate.recv().unwrap();
                let helper = idle();
                let pid = helper.child.as_ref().unwrap().id();
                send.send((pid, running(pid))).unwrap();
                Ok(helper)
            });
            assert_eq!(result.err().unwrap().to_string(), why);
            assert!(start.elapsed() < Duration::from_secs(5));
            open.send(()).unwrap();
            let (pid, ran) = pid.recv().unwrap();
            assert!(ran);
            gone(pid);
        }
    }

    #[test]
    fn within_passes_results_and_errors_on() {
        let control = Control::default();
        assert_eq!(within(&control, after(60_000), || Ok(1)).unwrap(), 1);
        let e = within::<()>(&control, after(60_000), || Err("no".into())).unwrap_err();
        assert_eq!(e.to_string(), "no");
        // Nothing starts after the deadline.
        let e = within::<()>(&control, Instant::now(), || unreachable!()).unwrap_err();
        assert_eq!(e.to_string(), wire::TIMEOUT);
    }

    /// The end of the output does not start a new period.
    #[test]
    fn one_time_limits_the_wait_for_an_end() {
        let mut helper = idle();
        let pid = helper.child.as_ref().unwrap().id();
        let start = Instant::now();
        let message = helper.ended(start);
        assert!(start.elapsed() < GRACE, "{:?}", start.elapsed());
        assert_eq!(message, "WIT component helper ended: it closed its output");
        gone(pid);
    }
}
