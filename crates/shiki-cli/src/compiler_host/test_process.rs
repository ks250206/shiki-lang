//! Isolated test cases. Never let a descendant holding stdio open block reaping.
use std::{
    io::{self, Read, Write},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

pub(super) struct Output {
    pub status: ExitStatus,
    pub timed_out: bool,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub pid: u32,
}

pub(super) const STREAM_LIMIT: usize = 1024 * 1024;

struct Tree {
    child: Child,
    reaped: bool,
    #[cfg(windows)]
    job: std::os::windows::io::OwnedHandle,
}

impl Tree {
    fn spawn(command: &mut Command) -> io::Result<Self> {
        #[cfg(windows)]
        return windows::spawn(command);
        #[cfg(not(windows))]
        {
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            Ok(Self {
                child: command.spawn()?,
                reaped: false,
            })
        }
    }

    #[cfg(unix)]
    fn exited(&mut self) -> io::Result<bool> {
        // Reserve the group leader's PID until killpg has finished. A
        // successful try_wait would release it for reuse too early.
        // SAFETY: waitid writes to a live, zeroed siginfo_t. WNOWAIT leaves
        // the child waitable. With WNOHANG a zero si_pid means no event.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            if libc::waitid(
                libc::P_PID,
                self.child.id(),
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            ) == -1
            {
                let error = io::Error::last_os_error();
                if error.raw_os_error() == Some(libc::ECHILD) {
                    self.reaped = true;
                }
                if error.kind() == io::ErrorKind::Interrupted {
                    return Ok(false);
                }
                return Err(error);
            }
            Ok(info.si_pid() != 0)
        }
    }

    #[cfg(not(unix))]
    fn exited(&mut self) -> io::Result<bool> {
        self.reaped = self.child.try_wait()?.is_some();
        Ok(self.reaped)
    }

    fn finish(&mut self) -> io::Result<ExitStatus> {
        #[cfg(windows)]
        windows::terminate(&self.job);
        if !self.reaped {
            #[cfg(unix)]
            // SAFETY: this unreaped child still owns the process group ID.
            unsafe {
                libc::killpg(self.child.id() as libc::pid_t, libc::SIGKILL);
            }
            #[cfg(not(unix))]
            let _ = self.child.kill();
        }
        let result = self.child.wait();
        self.reaped = true;
        result
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.finish();
        }
    }
}

// Drain both pipes even after reaching the limit. Keep a tail for runtime
// diagnostics and framed results, without an unbounded temporary file.
fn capture(
    mut pipe: impl Read + Send + 'static,
) -> io::Result<std::thread::JoinHandle<io::Result<Vec<u8>>>> {
    std::thread::Builder::new().spawn(move || {
        const MARK: &[u8] = b"\n[output truncated at 1 MiB]\n";
        let mut bytes = Vec::new();
        let mut buf = [0; 16384];
        let mut tail = std::collections::VecDeque::<u8>::new();
        let mut truncated = false;
        loop {
            let n = match pipe.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let head = n.min(STREAM_LIMIT / 2 - bytes.len());
            bytes.extend_from_slice(&buf[..head]);
            tail.extend(&buf[head..n]);
            if tail.len() > STREAM_LIMIT / 2 {
                tail.drain(..tail.len() - STREAM_LIMIT / 2);
                truncated = true;
            }
        }
        if truncated {
            bytes.extend_from_slice(MARK);
        }
        bytes.extend(tail);
        Ok(bytes)
    })
}

pub(super) fn run(
    command: &mut Command,
    timeout_ms: u32,
    case: Option<usize>,
) -> io::Result<Output> {
    #[cfg(any(unix, windows))]
    let signals = cancellation::Guard::install()?;
    let mut tree = Tree::spawn(
        command
            .stdin(if case.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped()),
    )?;
    let pid = tree.child.id();
    let start = Instant::now();
    let stdout = capture(tree.child.stdout.take().unwrap())?;
    let stderr = capture(tree.child.stderr.take().unwrap())?;
    if let Some(id) = case {
        writeln!(tree.child.stdin.take().unwrap(), "{id}")?;
    }
    let timeout = Duration::from_millis(timeout_ms.into());
    let timed_out = loop {
        #[cfg(any(unix, windows))]
        if signals.pending().is_some() {
            break false;
        }
        if tree.exited()? {
            break false;
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            break true;
        }
        std::thread::sleep(left.min(Duration::from_millis(5)));
    };
    let status = tree.finish()?;
    drop(tree);
    #[cfg(any(unix, windows))]
    if let Some(signal) = signals.pending() {
        if case.is_some() {
            let exe = std::path::Path::new(command.get_program());
            if exe.file_name().is_some_and(|name| name == "tests.exe")
                && std::fs::remove_file(exe).is_ok()
                && let Some(dir) = exe.parent()
            {
                let _ = std::fs::remove_dir(dir);
            }
        }
        drop(signals);
        #[cfg(unix)]
        // SAFETY: redeliver after restoring the previous disposition.
        unsafe {
            libc::raise(signal);
        }
        std::process::exit(128 + signal);
    }
    Ok(Output {
        status,
        timed_out,
        pid,
        stdout: stdout
            .join()
            .map_err(|_| io::Error::other("stdout reader failed"))??,
        stderr: stderr
            .join()
            .map_err(|_| io::Error::other("stderr reader failed"))??,
    })
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle},
        process::{ChildExt, CommandExt},
    };

    const CREATE_SUSPENDED: u32 = 4;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimits {
        time: [i64; 2],
        flags: u32,
        working_set: [usize; 2],
        processes: u32,
        affinity: usize,
        priority: u32,
        scheduling: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimits {
        basic: BasicLimits,
        io_counters: [u64; 6],
        memory: [usize; 4],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attributes: *const (), name: *const u16) -> RawHandle;
        fn SetInformationJobObject(
            job: RawHandle,
            class: i32,
            limits: *const ExtendedLimits,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: RawHandle, process: RawHandle) -> i32;
        fn TerminateJobObject(job: RawHandle, code: u32) -> i32;
        fn ResumeThread(thread: RawHandle) -> u32;
    }

    pub(super) fn terminate(job: &OwnedHandle) {
        // SAFETY: the job is live until the tree is dropped.
        unsafe {
            TerminateJobObject(job.as_raw_handle(), 1);
        }
    }

    pub(super) fn spawn(command: &mut Command) -> io::Result<Tree> {
        let mut limits = ExtendedLimits::default();
        limits.basic.flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: unnamed, non-inheritable job. Take sole ownership of a
        // successful handle and pass a live C-layout buffer of the given size.
        let job = unsafe {
            let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            if SetInformationJobObject(
                raw,
                JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                &limits,
                size_of::<ExtendedLimits>() as u32,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            job
        };
        // The suspended child cannot fork before assignment. On either
        // failure Tree::drop also kills and reaps an unassigned child.
        let child = command.creation_flags(CREATE_SUSPENDED).spawn()?;
        let tree = Tree {
            child,
            job,
            reaped: false,
        };
        // SAFETY: both handles are borrowed from the live tree.
        unsafe {
            if AssignProcessToJobObject(tree.job.as_raw_handle(), tree.child.as_raw_handle()) == 0
                || ResumeThread(tree.child.main_thread_handle().as_raw_handle()) == u32::MAX
            {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(tree)
    }
}

// Terminal interrupts reach the runner's process group, not the test group.
// Defer redelivery until the guard has killed and reaped the isolated tree.
#[cfg(unix)]
mod cancellation {
    use std::{
        io,
        sync::atomic::{AtomicI32, Ordering},
    };

    static PENDING: AtomicI32 = AtomicI32::new(0);

    extern "C" fn caught(signal: i32) {
        PENDING.store(signal, Ordering::Relaxed);
    }

    pub(super) struct Guard(Vec<(i32, libc::sigaction)>);

    impl Guard {
        pub(super) fn install() -> io::Result<Self> {
            let mut guard = Self(Vec::new());
            PENDING.store(0, Ordering::Relaxed);
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP, libc::SIGQUIT] {
                // SAFETY: the C handler only stores an atomic integer. Each
                // successfully replaced action is restored on every exit.
                unsafe {
                    let mut action: libc::sigaction = std::mem::zeroed();
                    action.sa_sigaction = caught as *const () as libc::sighandler_t;
                    libc::sigemptyset(&mut action.sa_mask);
                    let mut previous = std::mem::zeroed();
                    if libc::sigaction(signal, &action, &mut previous) != 0 {
                        return Err(io::Error::last_os_error());
                    }
                    guard.0.push((signal, previous));
                }
            }
            Ok(guard)
        }

        pub(super) fn pending(&self) -> Option<i32> {
            let signal = PENDING.load(Ordering::Relaxed);
            (signal != 0).then_some(signal)
        }
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            for (signal, previous) in &self.0 {
                // SAFETY: these are the successful calls' original actions.
                unsafe {
                    libc::sigaction(*signal, previous, std::ptr::null_mut());
                }
            }
        }
    }
}

#[cfg(windows)]
mod cancellation {
    use std::{
        io,
        sync::atomic::{AtomicBool, Ordering},
    };

    static PENDING: AtomicBool = AtomicBool::new(false);

    extern "system" fn interrupt(event: u32) -> i32 {
        // CTRL_C_EVENT and CTRL_BREAK_EVENT. The polling thread owns cleanup.
        if event > 1 {
            return 0;
        }
        PENDING.store(true, Ordering::Relaxed);
        1
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: extern "system" fn(u32) -> i32, add: i32) -> i32;
    }

    pub(super) struct Guard;
    impl Guard {
        pub(super) fn install() -> io::Result<Self> {
            PENDING.store(false, Ordering::Relaxed);
            // SAFETY: the callback has static lifetime and only sets an atomic.
            if unsafe { SetConsoleCtrlHandler(interrupt, 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self)
        }
        pub(super) fn pending(&self) -> Option<i32> {
            PENDING.load(Ordering::Relaxed).then_some(2)
        }
    }
    impl Drop for Guard {
        fn drop(&mut self) {
            // SAFETY: remove the handler installed by this guard.
            unsafe {
                SetConsoleCtrlHandler(interrupt, 0);
            }
        }
    }
}
