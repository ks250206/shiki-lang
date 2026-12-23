//! Run and spawn deliberately have disjoint grants. The old argv-only
//! permission never enables guest stdin, environment, cwd or stderr access.
use super::{Control, LIMIT, Policy, Result, Span, Value, array, int, read_text, string, text};
use serde::Deserialize;
use std::{collections::BTreeMap, io::ErrorKind, path::Path, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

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
        let mut child = command.spawn()?;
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
            _ = ctrl.interrupt() => Err("timeout or cancellation".into()),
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
