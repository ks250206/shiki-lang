---
title: Run Long External Programs
description: Start a command that takes hours, write its output to files, watch it and stop it. The policy sets the permitted directories and the deadline.
---

Use `start` from `std.process` for programs that run for a long time, such as simulations. It returns without waiting, and the output goes to files of any size. To receive the output of a short command as a string, use `Process.spawn`.

```shiki title="simulate.shiki"
import std.process as process

async fn simulate(dir: String) -> Result[Int, String] effects { Async, Clock, Console, FileSystem, Process } {
  let command = process.command("/bin/sh").with_args(["simulate.sh", dir + "/input.txt"])
  let child = await process.start(command, process.to_files(dir + "/out.log", dir + "/err.log"))?
  while await child.try_wait()? == None {
    println("running")
    await Task.sleep(200)?
  }
  await child.wait()
}

async fn main() effects { Async, Clock, Console, FileSystem, Process } {
  println(await simulate("first"))
}
```

```json title="host.json"
{
  "starts": [{
    "argv": ["/bin/sh", "simulate.sh", {"within": "runs"}],
    "output": {"within": "runs"},
    "timeout_ms": 86400000
  }]
}
```

```sh
mkdir -p runs/first && printf '1\n2\n' > runs/first/input.txt
echo 'while read -r step; do echo "step $step"; sleep 0.3; done < "$1"' > simulate.sh
shiki run simulate.shiki --policy host.json
```

```text title="Output (the number of running lines varies)"
running
running
running
running
Ok(0)
```

Standard output is in `runs/first/out.log` and standard error in `runs/first/err.log`. A second run prints `Err("first/out.log: File exists (os error 17)")`, because earlier results are never overwritten. Use a new directory for each run.

## Work with a running child

| Operation | Result |
| --- | --- |
| `process.start(command, files)` | `Ok(child)` once the program runs, `Err` if it cannot be executed |
| `child.try_wait()` | `Ok(None)` at once while the child runs, `Ok(Some(code))` after it has ended |
| `child.wait()` | Waits and returns `Ok(code)`, also for codes other than 0 |
| `child.kill()` | Stops the child and its descendants in the same process group, then returns `Ok(())` |

For `files`, pass `process.to_files(stdout, stderr)`, `process.to_file(path)` to combine both streams, or `process.discard()`. A child past its deadline gives the `Err` `process deadline exceeded`, a stopped one `process killed`.

A child that still runs is stopped when its `child` value is no longer used. This holds at the end of a function, for `return`, `?`, a trap, and cancellation by `Task.timeout` or `Task.select`. No child remains when the parent is killed either. Always finish with `wait` or `kill`. A native build stops the child after the last use of `child`, so a child that you start and never mention again stops at once. The interpreter stops it at the end of the function.

:::caution
When `Task.timeout(1000, child.wait())` runs out of time, it also stops the child. To look at the progress only, use `try_wait` and `Task.sleep`.
:::

## Permit it in the policy

`starts` is separate from `spawns` and `processes`. An existing policy does not permit `start`.

| Field | Value |
| --- | --- |
| `argv` | The absolute path of the executable and all arguments. From the second item on, a string or `{"within": "directory"}` |
| `env` | Names and values of environment variables. The child inherits none from the parent, so variables that MPI or other tools need go both here and in `with_env` |
| `cwd` | An absolute path or `{"within": "directory"}`. The current directory if omitted |
| `output` | `{"within": "directory"}`. If omitted, both streams must be discarded |
| `timeout_ms` | 1 to 604800000 (7 days). If omitted, the top-level `timeout_ms`: 10 seconds by default, at most 10 minutes |

A `within` directory is relative to the policy file and has to exist. The program passes paths relative to that directory. In the example, `first/input.txt` means `runs/first/input.txt`, and the child receives it as an absolute path. `Fs` paths start at `files.root` instead, so mind the difference when you use both.

These paths are an `Err` before anything starts:

- absolute paths and paths with `.`, `..`, an empty component, NUL, `\` or `:`
- paths with a symbolic link at any position, also if the link points into the permitted directory

Wildcards are not expanded. `*` is the name of a file. A permitted program itself runs with the permissions of the operating system, so list only programs you trust.

This works in the interpreter and in native builds (`--pipeline core`) on Linux and macOS, not on Windows, Wasm or JavaScript. [ADR 0376](https://github.com/ks250206/shiki-lang/blob/main/specification/0376-process-long-running-and-scoped-policy.md) has the full rules, including the limits: a descendant that moves to another group with `setsid` is not stopped.
