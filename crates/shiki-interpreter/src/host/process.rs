//! Run and spawn deliberately have disjoint grants. The old argv-only
//! permission never enables guest stdin, environment, cwd or stderr access.
use super::{Control, LIMIT, Policy, Result, Span, Value, array, int, read_text, string, text};
use serde::Deserialize;
use shiki_wit::spawning::Turn;
use std::{collections::BTreeMap, io::ErrorKind, path::Path, process::Stdio, time::Duration};
use tokio::{io::AsyncWriteExt, process::Command};

const STOPPED: &str = "timeout or cancellation";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Grant {
    argv: Vec<String>,
    #[serde(default)]
    stdin: bool,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    cwd: String,
}

/// The variables a program asks for, without a duplicate.
pub(super) fn environment(pairs: &Value) -> Result<BTreeMap<String, String>> {
    let mut env = BTreeMap::new();
    for pair in array(pairs) {
        let Value::Variant(_, fields, _) = pair else {
            unreachable!("checked pair")
        };
        let (key, value) = (text(&fields[0]), text(&fields[1]));
        if key.is_empty()
            || key.contains(['=', '\0'])
            || value.contains('\0')
            || env.insert(key.to_owned(), value.to_owned()).is_some()
        {
            return Err("invalid or duplicate environment variable".into());
        }
    }
    Ok(env)
}

/// A `ProcessOutput`.
pub(super) fn output(code: i32, out: String, err: String) -> Result<Value> {
    let fields = [
        ("code".into(), int(code.into())),
        ("stdout".into(), string(out)),
        ("stderr".into(), string(err)),
    ];
    Value::record(crate::types::PROCESS_OUTPUT, fields.into(), Span::default())
        .map_err(|e| e.message.into())
}

impl Policy {
    pub(super) async fn process(&self, ctrl: &Control, name: &str, a: &[Value]) -> Result<Value> {
        let path = text(&a[0]);
        let args = array(&a[1]).iter().map(text).collect::<Vec<_>>();
        let matches =
            |argv: &Vec<String>| argv.first().is_some_and(|s| s == path) && argv[1..] == args;
        let denied = || format!("permission denied: {name}");
        if !Path::new(path).is_absolute() {
            return Err(denied().into());
        }
        let mut command = Command::new(path);
        command
            .args(&args)
            .env_clear()
            .kill_on_drop(true)
            .stdout(Stdio::piped());
        let detailed = name == "Process.spawn";
        let mut input = "";
        if detailed {
            input = text(&a[2]);
            if input.len() > LIMIT {
                return Err("input exceeds 64 KiB".into());
            }
            let env = environment(&a[3])?;
            let cwd = text(&a[4]);
            if (!cwd.is_empty() && !Path::new(cwd).is_absolute())
                || !self.spawns.iter().any(|grant| {
                    matches(&grant.argv)
                        && (input.is_empty() || grant.stdin)
                        && grant.env == env
                        && grant.cwd == cwd
                })
            {
                return Err(denied().into());
            }
            command
                .envs(env)
                .stdin(Stdio::piped())
                .stderr(Stdio::piped());
            if !cwd.is_empty() {
                command.current_dir(cwd);
            }
        } else {
            if !self.processes.iter().any(matches) {
                return Err(denied().into());
            }
            command.stdin(Stdio::null()).stderr(Stdio::null());
        }
        // One limit for the wait before the start and for the child.
        let stopped = ctrl.interrupt();
        tokio::pin!(stopped);
        // The helper of a concurrent `Wit.call` must not inherit the pipes.
        // Its start can take long, so this wait ends like any other.
        let turn = tokio::select! {
            biased;
            _ = &mut stopped => return Err(STOPPED.into()),
            turn = async {
                loop {
                    if let Some(turn) = Turn::try_now() {
                        return turn;
                    }
                    tokio::time::sleep(Duration::from_millis(3)).await;
                }
            } => turn,
        };
        // The request may have come after the last look at it.
        if ctrl.cancelled() {
            return Err(STOPPED.into());
        }
        let child = command.spawn();
        drop(turn);
        let mut child = child?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take().ok_or("stdout unavailable")?;
        let stderr = child.stderr.take();
        let limit = self.receive_limit.0;
        // Pump all three pipes concurrently. Close stdin at EOF, even for
        // empty input. A command may intentionally consume only a prefix.
        let write = async move {
            if let Some(mut pipe) = stdin
                && let Err(error) = pipe.write_all(input.as_bytes()).await
                && error.kind() != ErrorKind::BrokenPipe
            {
                return Err(error.into());
            }
            Ok(())
        };
        let errors = async move {
            match stderr {
                Some(pipe) => read_text(pipe, limit).await,
                None => Ok(String::new()),
            }
        };
        let result = tokio::select! {
            biased;
            _ = &mut stopped => Err(STOPPED.into()),
            result = async {
                let (_, out, err) = tokio::try_join!(write,read_text(stdout,limit),errors)?;
                let status = child.wait().await?;
                if !detailed {
                    if !status.success() { return Err("nonzero exit status".into()); }
                    return Ok(string(out));
                }
                let code = status.code().ok_or("process terminated without exit code")?;
                output(code, out, err)
            } => result
        };
        if result.is_err() {
            let _ = child.start_kill();
            child.wait().await?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError},
        time::Instant,
    };

    /// A command that leaves a file behind, called through both operations.
    struct Fixture {
        dir: tempfile::TempDir,
        policy: Policy,
        args: Vec<Value>,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let shell = if cfg!(windows) {
                let root = std::env::var("SystemRoot").unwrap();
                [format!("{root}\\System32\\cmd.exe"), "/c".into()]
            } else {
                ["/bin/sh".into(), "-c".into()]
            };
            let script = format!("echo x>{}", dir.path().join("ran").display());
            let argv = [&shell[..], &[script]].concat();
            let policy = serde_json::from_value(serde_json::json!({
                "processes": [argv], "spawns": [{ "argv": argv }],
            }));
            let list = |items: Vec<Value>| Value::Array(items.into(), 1);
            let words = argv[1..].iter().cloned().map(string).collect();
            let args = vec![
                string(argv[0].clone()),
                list(words),
                string(String::new()),
                list(vec![]),
                string(String::new()),
            ];
            Self {
                dir,
                policy: policy.unwrap(),
                args,
            }
        }

        fn call(&self, name: &str, ctrl: &Control) -> std::result::Result<(), String> {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let called = runtime.block_on(self.policy.process(ctrl, name, &self.args));
            called.map(drop).map_err(|e| e.to_string())
        }

        fn ran(&self) -> bool {
            self.dir.path().join("ran").exists()
        }
    }

    fn control(timeout: Duration) -> (Control, Arc<OnceLock<Instant>>) {
        let stop = Arc::new(OnceLock::new());
        let ctrl = Control {
            host_timeout: Some(timeout),
            groups: vec![super::super::Scope::new(stop.clone(), 1)],
            ..Control::default()
        };
        (ctrl, stop)
    }

    /// Both tests take the spawn lock of the whole process and expect it to be
    /// free, so only one of them may run at a time.
    static SPAWN_TEST_GUARD: Mutex<()> = Mutex::new(());

    fn alone() -> MutexGuard<'static, ()> {
        // A failure of the other test is not one of this test.
        SPAWN_TEST_GUARD
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    const LONG: Duration = Duration::from_secs(60);
    const NAMES: [&str; 2] = ["Process.run", "Process.spawn"];

    /// The start of a helper that hangs holds the lock for as long.
    #[test]
    fn a_held_spawn_lock_stops_neither_the_timeout_nor_a_cancellation() {
        let _alone = alone();
        for name in NAMES {
            let fixture = Fixture::new();
            let turn = Turn::try_now().unwrap();
            let start = Instant::now();
            let (ctrl, _) = control(Duration::from_millis(100));
            assert_eq!(fixture.call(name, &ctrl), Err(STOPPED.into()));
            assert!(start.elapsed() >= Duration::from_millis(100));

            let (ctrl, stop) = control(LONG);
            let canceller = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(50));
                stop.set(Instant::now()).unwrap();
            });
            assert_eq!(fixture.call(name, &ctrl), Err(STOPPED.into()));
            canceller.join().unwrap();
            assert!(start.elapsed() < LONG / 4, "{:?}", start.elapsed());
            drop(turn);
            std::thread::sleep(Duration::from_millis(50));
            assert!(!fixture.ran(), "{name}");

            // The failed calls left the lock free, and the command works.
            assert_eq!(fixture.call(name, &control(LONG).0), Ok(()));
            assert!(fixture.ran(), "{name}");
        }
    }

    /// The lock becomes free right after the cancellation, so the waiting call
    /// can get it before it sees the request.
    #[test]
    fn a_cancelled_call_does_not_start_its_child() {
        let _alone = alone();
        for name in NAMES {
            let fixture = Fixture::new();
            for i in 0..20 {
                let turn = Turn::try_now().unwrap();
                let (ctrl, stop) = control(LONG);
                let other = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_micros(10_000 + 300 * i));
                    stop.set(Instant::now()).unwrap();
                    drop(turn);
                });
                assert_eq!(fixture.call(name, &ctrl), Err(STOPPED.into()));
                other.join().unwrap();
            }
            assert!(!fixture.ran(), "{name}");
        }
    }
}
