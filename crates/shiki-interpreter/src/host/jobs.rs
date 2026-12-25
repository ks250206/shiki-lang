//! Long-running child processes of `std.process` (ADR 0376): the `starts`
//! grants and the handle that owns a child. `shiki-rt/c/jobs.c` starts, stops
//! and reaps the child here and in native programs.
use super::{Control, Policy, Result, Value, text};
use serde::{
    Deserialize, Deserializer,
    de::{MapAccess, Visitor, value::MapAccessDeserializer},
};
use std::{
    collections::BTreeMap,
    marker::PhantomData,
    path::{Path, PathBuf},
};

/// Seven days. A grant without a deadline keeps `timeout_ms`.
const DEADLINE: usize = 604_800_000;

/// Read a JSON object. A derived struct also takes its fields as an array,
/// which native programs reject.
fn object<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<T, D::Error> {
    struct Object<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Object<T> {
        type Value = T;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, map: A) -> std::result::Result<T, A::Error> {
            T::deserialize(MapAccessDeserializer::new(map))
        }
    }
    d.deserialize_map(Object(PhantomData))
}

/// Read an optional field that is present. `null` is no way to omit it.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

/// A directory below which one value may vary.
pub(super) struct Scope {
    within: PathBuf,
    #[cfg_attr(not(unix), allow(dead_code))]
    root: Option<std::fs::File>,
}

impl<'de> Deserialize<'de> for Scope {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            within: PathBuf,
        }
        let Fields { within } = object(d)?;
        Ok(Self { within, root: None })
    }
}

impl Scope {
    /// Open the directory once, relative to the policy, like a file root.
    fn open(&mut self, base: &Path) -> std::io::Result<()> {
        if cfg!(unix) {
            self.within = base.join(&self.within).canonicalize()?;
            if self.within.to_str().is_none() {
                return Err(std::io::Error::other("path is not UTF-8"));
            }
            if !self.within.is_dir() {
                return Err(std::io::ErrorKind::NotADirectory.into());
            }
            self.root = Some(std::fs::File::open(&self.within)?);
        }
        Ok(())
    }
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Item {
    Exact(String),
    Scoped(Scope),
}

impl Default for Item {
    fn default() -> Self {
        Self::Exact(String::new())
    }
}

pub(super) struct Grant(Fields);

impl<'de> Deserialize<'de> for Grant {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        // Here and not in `open`, which only a policy file goes through.
        let fields: Fields = object(d)?;
        fields.check().map_err(serde::de::Error::custom)?;
        Ok(Self(fields))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fields {
    argv: Vec<Item>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    cwd: Item,
    #[serde(default, deserialize_with = "present")]
    output: Option<Scope>,
    #[cfg_attr(not(unix), allow(dead_code))]
    #[serde(default, deserialize_with = "present")]
    timeout_ms: Option<super::Bound<1, DEADLINE>>,
}

impl Fields {
    /// The rules for the values that are fixed.
    fn check(&self) -> std::result::Result<(), &'static str> {
        // The program itself is one absolute path.
        if !matches!(self.argv.first(), Some(Item::Exact(path)) if path.starts_with('/')) {
            return Err("starts: argv must begin with the absolute path of a program");
        }
        if matches!(&self.cwd, Item::Exact(cwd) if !cwd.is_empty() && !cwd.starts_with('/')) {
            return Err("starts: cwd must be an absolute path");
        }
        let exact = self
            .argv
            .iter()
            .chain([&self.cwd])
            .filter_map(|item| match item {
                Item::Exact(text) => Some(text),
                Item::Scoped(_) => None,
            });
        let env = self.env.iter().flat_map(|(key, value)| [key, value]);
        if exact.chain(env).any(|text| text.contains('\0')) {
            return Err("starts: a value contains NUL");
        }
        Ok(())
    }
}

impl Grant {
    /// Open the directories, relative to the policy file.
    pub(super) fn open(&mut self, base: &Path) -> std::result::Result<(), String> {
        let grant = &mut self.0;
        let scopes = grant
            .argv
            .iter_mut()
            .chain([&mut grant.cwd])
            .filter_map(|item| match item {
                Item::Scoped(scope) => Some(scope),
                Item::Exact(_) => None,
            })
            .chain(&mut grant.output);
        for scope in scopes {
            scope
                .open(base)
                .map_err(|e| format!("starts: cannot open {}: {e}", scope.within.display()))?;
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod platform {
    use super::*;

    #[derive(Clone, Default)]
    pub(crate) struct Jobs;
    impl Jobs {
        pub(crate) fn release(&self) {}
    }

    impl Policy {
        /// An operation of `std.process` on a child handle, if it is one.
        pub(in crate::host) fn job_op(
            &self,
            _: &Control,
            name: &str,
            a: &[Value],
        ) -> Option<Result<Value>> {
            (name == "Fs.open_reader" && text(&a[0]) == super::HANDLE)
                .then(|| Err("Process.start is available on Linux and macOS only".into()))
        }
    }
}

const HANDLE: &str = "\0process";

#[cfg(unix)]
mod platform {
    use super::{
        super::{array, string},
        *,
    };
    use std::{
        ffi::{CString, c_char, c_int, c_void},
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
        sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
        time::Duration,
    };

    unsafe extern "C" {
        fn shiki_job_start(
            argv: *const *const c_char,
            envp: *const *const c_char,
            cwd: c_int,
            out: c_int,
            err: c_int,
            timeout_ms: i64,
            error: *mut c_int,
        ) -> *mut c_void;
        fn shiki_job_poll(job: *mut c_void, code: *mut c_int) -> c_int;
        fn shiki_job_kill(job: *mut c_void);
        fn shiki_job_free(job: *mut c_void);
        fn shiki_job_directory(root: c_int, path: *const c_char, fd: *mut c_int) -> c_int;
        fn shiki_job_argument(root: c_int, path: *const c_char) -> c_int;
        fn shiki_job_output(root: c_int, path: *const c_char, fd: *mut c_int) -> c_int;
        fn shiki_job_forget(root: c_int, path: *const c_char, fd: c_int);
    }

    const SPAWN: &str = "Process.spawn";
    const START: &str = "\0start";
    const OUTSIDE: &str = "expected a relative path inside the permitted directory";

    /// A started child. Dropping it stops the child and waits for its end.
    struct Job(*mut c_void);
    // SAFETY: the job has no thread affinity, and every use is exclusive.
    unsafe impl Send for Job {}

    /// `JOB_*` of jobs.c.
    enum State {
        Running,
        Exited(u8),
        Signaled,
        Expired,
        Killed,
    }

    impl Job {
        fn poll(&mut self) -> State {
            let mut code = 0;
            // SAFETY: the pointer came from shiki_job_start and is not freed.
            match unsafe { shiki_job_poll(self.0, &mut code) } {
                0 => State::Running,
                1 => State::Exited(code as u8),
                3 => State::Expired,
                4 => State::Killed,
                _ => State::Signaled,
            }
        }
        fn kill(&mut self) {
            // SAFETY: as in poll.
            unsafe { shiki_job_kill(self.0) }
        }
    }

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: this is the only owner.
            unsafe { shiki_job_free(self.0) }
        }
    }

    #[derive(Default)]
    enum Slot {
        #[default]
        Empty,
        Started(Job),
        Closed,
    }

    /// The value behind the `FileReader` of a `std.process` child.
    pub(in crate::host) struct Handle {
        id: u64,
        slot: Mutex<Slot>,
    }

    impl Handle {
        fn slot(&self) -> MutexGuard<'_, Slot> {
            self.slot.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }

    #[derive(Default)]
    struct Registry {
        last: u64,
        handles: BTreeMap<u64, Weak<Handle>>,
    }

    /// The child handles of one execution, shared by its tasks.
    #[derive(Clone, Default)]
    pub(crate) struct Jobs(Arc<Mutex<Registry>>);

    impl Jobs {
        fn registry(&self) -> MutexGuard<'_, Registry> {
            self.0.lock().unwrap_or_else(PoisonError::into_inner)
        }
        fn open(&self) -> Arc<Handle> {
            let mut registry = self.registry();
            registry
                .handles
                .retain(|_, handle| handle.strong_count() > 0);
            registry.last += 1;
            let id = registry.last;
            let handle = Arc::new(Handle {
                id,
                slot: Mutex::default(),
            });
            registry.handles.insert(id, Arc::downgrade(&handle));
            handle
        }
        fn find(&self, id: &str) -> Option<Arc<Handle>> {
            self.registry().handles.get(&id.parse().ok()?)?.upgrade()
        }
        /// Stop the children whose handles outlive the run.
        pub(crate) fn release(&self) {
            let handles = std::mem::take(&mut self.registry().handles);
            for handle in handles.values().filter_map(Weak::upgrade) {
                *handle.slot() = Slot::Closed;
            }
        }
    }

    fn c_text(s: &str) -> Result<CString> {
        CString::new(s).map_err(|_| OUTSIDE.into())
    }

    fn checked(code: c_int, path: &str) -> Result<()> {
        match code {
            0 => Ok(()),
            -1 => Err(OUTSIDE.into()),
            -2 => Err(format!("path contains a symbolic link: {path}").into()),
            code => Err(format!("{path}: {}", std::io::Error::from_raw_os_error(code)).into()),
        }
    }

    impl Scope {
        fn fd(&self) -> c_int {
            // Without a policy file no directory is open, and every use fails.
            self.root.as_ref().map_or(-1, AsRawFd::as_raw_fd)
        }
        fn directory(&self, path: &str) -> Result<OwnedFd> {
            let (name, mut fd) = (c_text(path)?, -1);
            // SAFETY: the root is open and both pointers are valid.
            checked(
                unsafe { shiki_job_directory(self.fd(), name.as_ptr(), &mut fd) },
                path,
            )?;
            // SAFETY: the call returned a new descriptor.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
        fn argument(&self, path: &str) -> Result<String> {
            let name = c_text(path)?;
            // SAFETY: as in directory.
            checked(
                unsafe { shiki_job_argument(self.fd(), name.as_ptr()) },
                path,
            )?;
            let root = self.within.to_str().ok_or("path is not UTF-8")?;
            Ok(format!("{}/{path}", root.strip_suffix('/').unwrap_or(root)))
        }
        fn output(&self, path: &str) -> Result<OwnedFd> {
            let (name, mut fd) = (c_text(path)?, -1);
            // SAFETY: as in directory.
            checked(
                unsafe { shiki_job_output(self.fd(), name.as_ptr(), &mut fd) },
                path,
            )?;
            // SAFETY: the call returned a new descriptor.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        }
        /// Remove the file that `output` created, unless another one has taken
        /// its name.
        fn forget(&self, path: &str, file: &OwnedFd) {
            if let Ok(name) = c_text(path) {
                // SAFETY: as in directory, and the file is open.
                unsafe { shiki_job_forget(self.fd(), name.as_ptr(), file.as_raw_fd()) }
            }
        }
    }

    /// What a program asks to start.
    struct Request<'a> {
        argv: Vec<&'a str>,
        env: BTreeMap<String, String>,
        cwd: &'a str,
        output: [&'a str; 2],
    }

    impl Grant {
        /// Compare everything that is fixed.
        fn matches(&self, r: &Request) -> bool {
            let grant = &self.0;
            grant.argv.len() == r.argv.len()
                && grant.argv.iter().zip(&r.argv).all(|(item, s)| match item {
                    Item::Exact(exact) => exact == s,
                    Item::Scoped(_) => true,
                })
                && grant.env == r.env
                && match &grant.cwd {
                    Item::Exact(cwd) => cwd == r.cwd,
                    Item::Scoped(_) => true,
                }
                && (grant.output.is_some() || r.output == ["", ""])
        }

        /// Resolve what may vary: the directory, and arguments as full paths.
        fn resolve(&self, r: &Request) -> Result<(Option<OwnedFd>, Vec<CString>)> {
            let cwd = match &self.0.cwd {
                Item::Scoped(scope) => Some(scope.directory(r.cwd)?),
                Item::Exact(cwd) if cwd.is_empty() => None,
                Item::Exact(cwd) => {
                    c_text(cwd)?;
                    let file = std::fs::File::open(cwd).and_then(|f| {
                        if f.metadata()?.is_dir() {
                            Ok(f)
                        } else {
                            // ENOTDIR is 20 on Linux and macOS.
                            Err(std::io::Error::from_raw_os_error(20))
                        }
                    });
                    Some(file.map_err(|e| format!("{cwd}: {e}"))?.into())
                }
            };
            let argv = self.0.argv.iter().zip(&r.argv).map(|(item, s)| match item {
                Item::Exact(_) => c_text(s),
                Item::Scoped(scope) => c_text(&scope.argument(s)?),
            });
            Ok((cwd, argv.collect::<Result<_>>()?))
        }

        fn start(
            &self,
            r: &Request,
            cwd: Option<OwnedFd>,
            argv: Vec<CString>,
            handle: &Handle,
            timeout: Duration,
        ) -> Result<()> {
            let mut made = Vec::new();
            let mut start = || {
                for (i, path) in r.output.iter().enumerate() {
                    // Both streams may share one file.
                    if let Some(scope) = &self.0.output
                        && !path.is_empty()
                        && (i == 0 || r.output[0] != *path)
                    {
                        made.push((*path, scope.output(path)?));
                    }
                }
                let env = r
                    .env
                    .iter()
                    .map(|(k, v)| c_text(&format!("{k}={v}")))
                    .collect::<Result<Vec<_>>>()?;
                let pointers = |list: &[CString]| {
                    list.iter()
                        .map(|s| s.as_ptr())
                        .chain([std::ptr::null()])
                        .collect::<Vec<_>>()
                };
                let (argv, env) = (pointers(&argv), pointers(&env));
                let fd = |path: &str| {
                    made.iter()
                        .find(|(name, _)| *name == path)
                        .map_or(-1, |(_, fd)| fd.as_raw_fd())
                };
                let timeout = self
                    .0
                    .timeout_ms
                    .as_ref()
                    .map_or(timeout.as_millis() as i64, |n| n.0 as i64);
                let mut slot = handle.slot();
                if !matches!(*slot, Slot::Empty) {
                    return Err("process handle already used".into());
                }
                let mut error = 0;
                // SAFETY: both lists end with a null pointer and outlive the
                // call, which keeps no pointer and borrows the descriptors.
                let job = unsafe {
                    shiki_job_start(
                        argv.as_ptr(),
                        env.as_ptr(),
                        cwd.as_ref().map_or(-1, AsRawFd::as_raw_fd),
                        fd(r.output[0]),
                        fd(r.output[1]),
                        timeout,
                        &mut error,
                    )
                };
                if job.is_null() {
                    return Err(std::io::Error::from_raw_os_error(error).into());
                }
                *slot = Slot::Started(Job(job));
                Ok(())
            };
            let result = start();
            if result.is_err()
                && let Some(scope) = &self.0.output
            {
                for (path, file) in &made {
                    scope.forget(path, file);
                }
            }
            result
        }
    }

    impl Policy {
        /// An operation of `std.process` on a child handle, if it is one.
        pub(in crate::host) fn job_op(
            &self,
            ctrl: &Control,
            name: &str,
            a: &[Value],
        ) -> Option<Result<Value>> {
            match (name, a.first()?) {
                ("Fs.open_reader", path) if text(path) == HANDLE => {
                    Some(Ok(Value::Handle("FileReader", ctrl.jobs.open())))
                }
                (SPAWN, path) if text(path) == START => Some(self.job_start(ctrl, a)),
                (_, Value::Handle("FileReader", handle)) if name.starts_with("Io.") => {
                    let handle = handle.clone().downcast::<Handle>().ok()?;
                    Some(use_handle(ctrl, name, &handle))
                }
                _ => None,
            }
        }

        // Process.spawn("\0start", [handle, stdout, stderr, program, args...],
        // stdin, env, cwd). An empty output name discards the stream.
        fn job_start(&self, ctrl: &Control, a: &[Value]) -> Result<Value> {
            let args = array(&a[1]).iter().map(text).collect::<Vec<_>>();
            let [id, out, err, argv @ ..] = &args[..] else {
                return Err("invalid native host call".into());
            };
            if argv.is_empty() {
                return Err("invalid native host call".into());
            }
            if !text(&a[2]).is_empty() {
                return Err("Process.start does not take standard input".into());
            }
            let request = Request {
                argv: argv.to_vec(),
                env: super::super::process::environment(&a[3])?,
                cwd: text(&a[4]),
                output: [out, err],
            };
            for path in [request.cwd, out, err] {
                c_text(path)?;
            }
            let mut denied: super::super::Error = "permission denied: Process.start".into();
            for grant in self.starts.iter().filter(|grant| grant.matches(&request)) {
                match grant.resolve(&request) {
                    // A later grant with other directories may still fit.
                    Err(error) => denied = error,
                    Ok((cwd, argv)) => {
                        let handle = ctrl.jobs.find(id).ok_or("process handle already used")?;
                        grant.start(&request, cwd, argv, &handle, self.timeout())?;
                        return super::super::process::output(0, String::new(), String::new());
                    }
                }
            }
            Err(denied)
        }
    }

    fn use_handle(ctrl: &Control, name: &str, handle: &Handle) -> Result<Value> {
        let (wait, mut stop) = (name == "Io.read_until", name == "Io.close");
        match name {
            "Io.read_line" => return super::super::io::option(Some(string(handle.id.to_string()))),
            "Io.read" | "Io.read_until" | "Io.close" => {}
            _ => return Err("process handle is not a stream".into()),
        }
        let mut interrupted = false;
        let mut pause = 1;
        let state = loop {
            {
                let mut slot = handle.slot();
                let Slot::Started(job) = &mut *slot else {
                    if stop {
                        *slot = Slot::Closed;
                        return Ok(super::super::io::unit());
                    }
                    return Err("process not started".into());
                };
                if stop {
                    job.kill();
                }
                match job.poll() {
                    State::Running => {}
                    state => break state,
                }
            }
            if !wait && !stop {
                return super::super::io::option(None);
            }
            // An interrupted wait stops the child, as in Process.spawn.
            if wait && !stop && ctrl.cancelled() {
                (stop, interrupted) = (true, true);
            } else {
                std::thread::sleep(Duration::from_millis(pause));
                pause = (pause + 1).min(20);
            }
        };
        if interrupted {
            return Err("timeout or cancellation".into());
        }
        if stop {
            return Ok(super::super::io::unit());
        }
        match state {
            State::Exited(code) => {
                super::super::io::option(Some(crate::standard::array_slice(&[code])?))
            }
            State::Expired => Err("process deadline exceeded".into()),
            State::Killed => Err("process killed".into()),
            _ => Err("process terminated without exit code".into()),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn a_failed_start_keeps_the_file_of_another_task() {
            let dir = tempfile::tempdir().unwrap();
            let mut scope = Scope {
                within: dir.path().into(),
                root: None,
            };
            scope.open(Path::new("/")).unwrap();
            let log = dir.path().join("log");
            let made = scope.output("log").unwrap();
            scope.forget("log", &made);
            assert!(!log.exists());
            // Another task rotates the new file before the start fails.
            let made = scope.output("log").unwrap();
            std::fs::rename(&log, dir.path().join("log.1")).unwrap();
            std::fs::write(&log, "replacement").unwrap();
            scope.forget("log", &made);
            assert_eq!(std::fs::read_to_string(&log).unwrap(), "replacement");
            assert!(dir.path().join("log.1").exists());
            // Nor does it follow a link to its own file.
            std::fs::remove_file(&log).unwrap();
            std::os::unix::fs::symlink("log.1", &log).unwrap();
            scope.forget("log", &made);
            assert!(log.is_symlink() && dir.path().join("log.1").exists());
        }
    }
}
pub(crate) use platform::Jobs;
