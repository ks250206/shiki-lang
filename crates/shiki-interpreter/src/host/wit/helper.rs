//! The parent's half of `"engine": "wasmtime"` (ADR 0364 section 7, ADR
//! 0365). It checks the grant's component against the WIT, starts the helper
//! with nothing but its pipes, and gives up on it after the deadline. The
//! helper limits its own memory before it reads anything.
use super::{Control, Result, wire};
use crate::wit_schema::{Direction, Schema};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How long the helper may take to report the end of a call that has to stop.
/// After that it is killed.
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
    /// The types of each component, by the hash of its bytes.
    components: Mutex<HashMap<Digest, Arc<Schema>>>,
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
    /// The types of a component. It must not ask the host for a function. The
    /// helper checks the other imports before it compiles.
    pub(super) fn types(&self, bytes: &[u8]) -> Result<Arc<Schema>> {
        use wit_parser::decoding::{DecodedWasm, decode};
        let digest = Sha256::digest(bytes).into();
        if let Some(schema) = lock(&self.components).get(&digest) {
            return Ok(schema.clone());
        }
        if !wasmparser::Parser::is_component(bytes) {
            return Err("expected a WIT component, not a core module".into());
        }
        let DecodedWasm::Component(resolve, world) =
            decode(bytes).map_err(|e| format!("invalid WIT component: {e:#}"))?
        else {
            return Err("expected executable WIT component".into());
        };
        let schema = Schema::decoded(resolve, world)?;
        let imports = schema
            .functions
            .iter()
            .filter(|f| f.key.direction == Direction::Import)
            .map(|f| format!("'{}'", f.key.canonical()))
            .collect::<Vec<_>>();
        if !imports.is_empty() {
            return Err(format!(
                "WIT component imports capabilities that no policy grants: {}",
                imports.join(", ")
            )
            .into());
        }
        let schema = Arc::new(schema);
        let mut known = lock(&self.components);
        if known.len() >= COMPONENTS {
            known.clear();
        }
        known.insert(digest, schema.clone());
        Ok(schema)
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
            None => Helper::start(path)?,
        };
        let helper = self.helper.insert(helper);
        if !helper.greeted {
            helper.send(&[b"hello"]);
            let (reply, stop) = helper.receive(None, control, deadline)?;
            let reply = reply?;
            if reply.first().map(Vec::as_slice) != Some(wire::PROTOCOL.as_bytes()) {
                helper.kill();
                return Err(format!(
                    "{} is not a WIT component helper for this version of shiki",
                    path.display()
                )
                .into());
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
    child: Child,
    /// Frames for the thread that writes. A helper that does not read cannot
    /// block the caller then.
    requests: Option<Sender<Vec<u8>>>,
    replies: Receiver<(Instant, Frame)>,
    threads: Vec<JoinHandle<()>>,
    errors: Arc<Mutex<Vec<u8>>>,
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
        // All three end with the process, or when the pipe closes.
        let threads = vec![
            std::thread::spawn(move || {
                for frame in frames {
                    // The missing reply reports a failed write.
                    if wire::write(&mut input, &frame).is_err() {
                        return;
                    }
                }
            }),
            std::thread::spawn(move || {
                while let Ok(Some(reply)) = wire::read(&mut output) {
                    if send.send((Instant::now(), reply)).is_err() {
                        return;
                    }
                }
            }),
            std::thread::spawn(move || {
                let mut chunk = [0; 1024];
                while let Ok(n @ 1..) = stderr.read(&mut chunk) {
                    let mut kept = lock(&kept);
                    let room = 1024 - kept.len();
                    kept.extend(&chunk[..n.min(room)]);
                }
            }),
        ];
        Ok(Self {
            child,
            requests: Some(requests),
            replies,
            threads,
            errors,
            greeted: false,
            usable: true,
            loaded: HashMap::new(),
            calls: 0,
        })
    }

    fn if_alive(mut self) -> Option<Self> {
        let running = matches!(self.child.try_wait(), Ok(None));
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
                    let message = self.ended();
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

    /// The output closed. Say why, with what the helper wrote to stderr.
    fn ended(&mut self) -> String {
        // One that ends by itself keeps its own exit status.
        let limit = Instant::now() + GRACE;
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < limit {
            std::thread::sleep(POLL);
        }
        self.kill();
        let status = self
            .child
            .wait()
            .map_or_else(|e| e.to_string(), |s| s.to_string());
        self.join();
        let errors = lock(&self.errors);
        let errors = String::from_utf8_lossy(&errors);
        match errors.trim() {
            "" => format!("WIT component helper ended: {status}"),
            text => format!("WIT component helper ended: {status}: {text}"),
        }
    }

    fn kill(&mut self) {
        self.usable = false;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn join(&mut self) {
        self.requests = None;
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.join();
    }
}
