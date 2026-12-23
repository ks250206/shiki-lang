//! The parent's half: starts the helper with nothing but its pipes, gives up
//! after a deadline and kills it. It does not use Wasmtime.
use component_helper_eval::wire;
use std::{
    collections::VecDeque,
    io::Read,
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, channel},
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// How long the helper may take to report a timeout or a cancellation. After
/// that the parent stops trusting it and kills it.
pub const GRACE: Duration = Duration::from_millis(250);

/// The parent's own record of a call. It decides without the helper's help.
pub struct Pending {
    pub deadline: Instant,
    pub cancelled: Option<Instant>,
}

impl Pending {
    /// When to give up waiting.
    pub fn kill_at(&self) -> Instant {
        self.cancelled
            .map_or(self.deadline, |at| at.min(self.deadline))
            + GRACE
    }

    /// A result is delivered only if it arrived in time and nobody cancelled.
    pub fn accept(&self, arrived: Instant) -> Result<(), String> {
        if self.cancelled.is_some() {
            return Err("cancelled: result discarded by the parent".into());
        }
        if arrived > self.deadline {
            return Err("timeout: result discarded by the parent".into());
        }
        Ok(())
    }
}

// Cargo sets this for tests but not for examples.
pub const HELPER: &str = match option_env!("CARGO_BIN_EXE_shiki-component-helper") {
    Some(path) => path,
    None => "",
};

pub struct Client {
    pub child: Child,
    input: ChildStdin,
    replies: Receiver<(Instant, Vec<Vec<u8>>)>,
    errors: Option<JoinHandle<String>>,
    calls: u64,
    pending: VecDeque<(u64, Pending)>,
    _job: job::Job,
}

pub struct Reply {
    pub stats: String,
    pub value: Option<String>,
}

impl Reply {
    pub fn stat(&self, name: &str) -> u64 {
        stat(&self.stats, name)
    }
}

pub fn stat(stats: &str, name: &str) -> u64 {
    let found = stats
        .split(' ')
        .find_map(|s| s.strip_prefix(name)?.strip_prefix('='));
    found
        .unwrap_or_else(|| panic!("no {name} in `{stats}`"))
        .parse()
        .unwrap()
}

impl Client {
    /// `memory` limits the committed bytes of the whole process.
    pub fn start(helper: &Path, memory: Option<usize>) -> Self {
        let mut child = Command::new(helper)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let job = job::Job::new(&child, memory);
        let input = child.stdin.take().unwrap();
        let mut output = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let errors = std::thread::spawn(move || {
            let mut text = Vec::new();
            let _ = stderr.read_to_end(&mut text);
            String::from_utf8_lossy(&text).trim().to_string()
        });
        let (send, replies) = channel();
        std::thread::spawn(move || {
            while let Ok(Some(reply)) = wire::read(&mut output) {
                if send.send((Instant::now(), reply)).is_err() {
                    return;
                }
            }
        });
        Self {
            child,
            input,
            replies,
            errors: Some(errors),
            calls: 0,
            pending: VecDeque::new(),
            _job: job,
        }
    }

    pub fn send(&mut self, fields: &[&[u8]]) {
        // A write to a dead helper fails; the reply then reports it.
        let _ = wire::write(&mut self.input, fields);
    }

    /// Kills the helper when it does not answer in time.
    pub fn receive(&mut self, limit: Duration) -> Result<Vec<Vec<u8>>, String> {
        self.receive_at(limit).1
    }

    fn receive_at(&mut self, limit: Duration) -> (Instant, Result<Vec<Vec<u8>>, String>) {
        let (arrived, reply) = match self.replies.recv_timeout(limit) {
            Ok(r) => r,
            Err(e) => {
                let _ = self.child.kill();
                let status = self.child.wait().unwrap();
                let errors = self.errors.take().map(|t| t.join().unwrap());
                let message = match e {
                    RecvTimeoutError::Timeout => "killed: no reply in time".into(),
                    RecvTimeoutError::Disconnected => {
                        format!("died: {status}: {}", errors.unwrap_or_default())
                    }
                };
                return (Instant::now(), Err(message));
            }
        };
        let reply = match &reply[0][..] {
            b"ok" => Ok(reply[1..].to_vec()),
            _ => Err(String::from_utf8(reply[1].clone()).unwrap()),
        };
        (arrived, reply)
    }

    pub fn hello(&mut self) -> String {
        self.send(&[b"hello"]);
        String::from_utf8(self.receive(Duration::from_secs(10)).unwrap().remove(0)).unwrap()
    }

    /// Returns the component number and the check and compile time in us.
    pub fn load_within(
        &mut self,
        bytes: &[u8],
        exports: &[&str],
        limit: Duration,
    ) -> Result<(u64, u64), String> {
        self.send(&[b"load", exports.join("\n").as_bytes(), bytes]);
        let reply = self.receive(limit)?;
        let n = |i: usize| u64::from_le_bytes(reply[i].as_slice().try_into().unwrap());
        Ok((n(0), n(1)))
    }

    pub fn load(&mut self, bytes: &[u8], exports: &[&str]) -> Result<u64, String> {
        Ok(self.load_within(bytes, exports, Duration::from_secs(30))?.0)
    }

    /// Sends a call without waiting. Returns its number.
    pub fn begin(&mut self, id: u64, export: &str, args: &[&str], timeout_ms: u64) -> u64 {
        self.calls += 1;
        let (id, call, timeout) = (
            id.to_le_bytes(),
            self.calls.to_le_bytes(),
            timeout_ms.to_le_bytes(),
        );
        let mut fields: Vec<&[u8]> = vec![b"call", &id, &call, &timeout, export.as_bytes()];
        fields.extend(args.iter().map(|a| a.as_bytes()));
        let deadline = Instant::now() + Duration::from_millis(timeout_ms);
        self.pending.push_back((
            self.calls,
            Pending {
                deadline,
                cancelled: None,
            },
        ));
        self.send(&fields);
        self.calls
    }

    pub fn cancel(&mut self, call: u64) {
        if let Some((_, p)) = self.pending.iter_mut().find(|(c, _)| *c == call) {
            p.cancelled.get_or_insert_with(Instant::now);
        }
        self.send(&[b"cancel", &call.to_le_bytes()]);
    }

    /// Waits for the oldest call: until its deadline and `GRACE`, no longer.
    pub fn finish(&mut self) -> Result<Reply, String> {
        let (_, pending) = self.pending.pop_front().expect("no call was sent");
        let left = pending.kill_at().saturating_duration_since(Instant::now());
        let (arrived, reply) = self.receive_at(left);
        let reply = reply?;
        pending.accept(arrived)?;
        let mut reply = reply.into_iter().map(|f| String::from_utf8(f).unwrap());
        Ok(Reply {
            stats: reply.next().unwrap(),
            value: reply.next(),
        })
    }

    pub fn call(&mut self, id: u64, export: &str, args: &[&str]) -> Result<Reply, String> {
        self.begin(id, export, args, 5_000);
        self.finish()
    }

    pub fn value(&mut self, id: u64, export: &str, args: &[&str]) -> String {
        self.call(id, export, args).unwrap().value.unwrap()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(windows)]
mod job {
    //! A job object limits memory and ends the helper with its parent.
    use std::{os::windows::io::AsRawHandle, process::Child};
    use windows_sys::Win32::{Foundation::*, System::JobObjects::*};

    pub struct Job(HANDLE);
    // The handle is only closed, once, by the owner.
    unsafe impl Send for Job {}

    impl Job {
        pub fn new(child: &Child, memory: Option<usize>) -> Self {
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                assert!(!job.is_null());
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags =
                    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
                info.BasicLimitInformation.ActiveProcessLimit = 1;
                if let Some(bytes) = memory {
                    info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                    info.ProcessMemoryLimit = bytes;
                }
                let size = size_of_val(&info) as u32;
                assert_ne!(
                    SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        size
                    ),
                    0
                );
                assert_ne!(AssignProcessToJobObject(job, child.as_raw_handle()), 0);
                Job(job)
            }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }
}

#[cfg(not(windows))]
mod job {
    //! Not evaluated here: #674 needs rlimits or cgroups for the same effect.
    pub struct Job;
    impl Job {
        pub fn new(_: &std::process::Child, _: Option<usize>) -> Self {
            Job
        }
    }
}
