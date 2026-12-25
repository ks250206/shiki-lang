//! Isolated test cases. Never let a descendant holding stdio open block reaping.
use std::{
    io::{self, Read, Seek},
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

struct Tree {
    child: Child,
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
            })
        }
    }

    fn terminate(&mut self) {
        #[cfg(unix)]
        // SAFETY: the child leads its own group, separate from the runner.
        unsafe {
            libc::killpg(self.child.id() as libc::pid_t, libc::SIGKILL);
        }
        #[cfg(windows)]
        windows::terminate(&self.job);
        let _ = self.child.kill();
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        self.terminate();
        let _ = self.child.wait();
    }
}

pub(super) fn run(command: &mut Command, timeout_ms: u32) -> io::Result<Output> {
    #[cfg(unix)]
    let signals = cancellation::Guard::install()?;
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    let mut tree = Tree::spawn(
        command
            .stdin(Stdio::null())
            .stdout(stdout.try_clone()?)
            .stderr(stderr.try_clone()?),
    )?;
    let pid = tree.child.id();
    let start = Instant::now();
    let timeout = Duration::from_millis(timeout_ms.into());
    let (status, timed_out) = loop {
        #[cfg(unix)]
        if let Some(signal) = signals.pending() {
            drop(tree);
            drop(signals);
            // SAFETY: restore the caller's disposition before redelivery.
            unsafe {
                libc::raise(signal);
            }
            return Err(io::Error::new(io::ErrorKind::Interrupted, "test cancelled"));
        }
        if let Some(status) = tree.child.try_wait()? {
            break (status, false);
        }
        let left = timeout.saturating_sub(start.elapsed());
        if left.is_zero() {
            tree.terminate();
            break (tree.child.wait()?, true);
        }
        std::thread::sleep(left.min(Duration::from_millis(5)));
    };
    drop(tree);
    let read = |f: &mut std::fs::File| -> io::Result<Vec<u8>> {
        f.rewind()?;
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    Ok(Output {
        status,
        timed_out,
        stdout: read(&mut stdout)?,
        stderr: read(&mut stderr)?,
        pid,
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
        let tree = Tree { child, job };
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
            for signal in [libc::SIGINT, libc::SIGTERM] {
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
