# ADR 0376 — Long-running child processes and directory-scoped grants

[Issue #685](https://github.com/ks250206/shiki-lang/issues/685), part of
[#682](https://github.com/ks250206/shiki-lang/issues/682), 2026-12-24.
`std.process` starts a child without waiting for it, watches it, stops it and
writes its output to files of any size. A new policy key, `starts`, permits
this. `Process.run`, `Process.spawn`, `processes` and `spawns` from
[ADR 0065](0065-host-files-process.md) keep their grants, limits and
messages. It works in the interpreter and Native Core on Linux and macOS.

## API

```shiki
import std.process as process

async fn simulate(dir: String) -> Result[Int, String] effects { Async, Clock, FileSystem, Process } {
  let job = process.command("/opt/md/bin/md").with_args(["-in", dir + "/in.txt"]).with_cwd(dir)
  let child = await process.start(job, process.to_files(dir + "/out.log", dir + "/err.log"))?
  while await child.try_wait()? == None { await Task.sleep(1000)? }
  await child.wait()
}
```

| Function | Result |
| --- | --- |
| `start(cmd, files)` | `Result[Child, String]`, as soon as the program runs. A program that cannot be executed is an error here |
| `child.try_wait()` | `Ok(None)` while the child runs, otherwise as `wait`. It never waits |
| `child.wait()` | `Ok(code)` for every exit code |
| `child.kill()` | `Ok(())` once the child is gone. An ended child keeps its exit code |
| `discard()`, `to_file(path)`, `to_files(stdout, stderr)` | The `Redirect` for `start`. An empty name discards the stream. Equal names share one file in the order of the writes |

`wait` and `try_wait` report `process deadline exceeded`, `process killed` or
`process terminated without exit code` (another signal) as `Err`. The answer
stays the same for later calls. `start` and the three methods
have the effects `Async`, `FileSystem` and `Process`.

The child reads `/dev/null`. A `Command` with standard input is an error. The
environment contains the pairs of the command and nothing from the parent, so
variables such as those of an MPI launcher have to appear both in the grant
and in the command.

## Policy

```json
{
  "timeout_ms": 10000,
  "starts": [{
    "argv": ["/opt/md/bin/md", "-in", {"within": "runs"}],
    "env": {"OMP_NUM_THREADS": "4"},
    "cwd": {"within": "runs"},
    "output": {"within": "runs"},
    "timeout_ms": 86400000
  }]
}
```

| Field | Meaning |
| --- | --- |
| `argv` | Required. The first item is the absolute path of the executable. Every other item is either exact text or `{"within": DIR}`. The number of arguments is fixed |
| `env` | Exact names and values, empty by default |
| `cwd` | An exact absolute path, `""` (default) for the current directory, or `{"within": DIR}` |
| `output` | `{"within": DIR}`. Without it both streams must be discarded |
| `timeout_ms` | 1 to 604,800,000 (7 days). Without it the deadline is the top-level `timeout_ms`, 10 seconds by default and at most 600,000 |

`starts` is separate from `processes` and `spawns` in both directions. An
existing policy file permits no start, and a `starts` entry permits neither
`Process.run` nor `Process.spawn`. Those keys accept no `within` and no limit
of their own. An unknown field, a wrong type, `null`, an array in place of an
object, a relative path of an executable or `cwd`, a value out of range or a
directory that does not exist makes the policy invalid before `main` runs. The
interpreter and native programs reject the same files. A Rust program that
embeds the interpreter and deserializes a `Policy` itself gets the same
errors, except for the directories: only `Policy::load` opens them, and
without it every use of `within` fails.

The upper bound is explicit because a grant without an end cannot be told
from a forgotten one. Seven days cover a long simulation on one machine.
Longer work belongs to a job scheduler, which is out of scope.

### Paths below a directory

`DIR` is relative to the policy file. It is resolved once, when the policy is
loaded, and stays open. A link in `DIR` itself is therefore the choice of the
policy's author.

The program passes a path relative to `DIR`. The rules are the same for
`cwd`, an argument and an output file:

* Empty paths, absolute paths, `.`, `..`, empty components (`a//b`, `a/`),
  `\`, `:` and NUL are errors. `DIR` itself is not below `DIR`.
* Each component is opened relative to its parent without following links. A
  symbolic link anywhere in the path is an error, also when it points into
  `DIR`.
* There are no patterns. `*` is the name of a file.

The child changes to the directory that was opened, not to its name, so a
rename after the check has no effect. An argument reaches the program as an
absolute path, so a name that starts with `-` cannot become an option. It may
name an entry that does not exist yet, for a file the program is to create.
Output files are created exclusively. A name that is taken is an error and
the existing file is unchanged. When the start fails, the files made for it
are removed. A name that by then stands for another file, by device and
inode, is left alone, for example after a log rotation.

When no entry matches, the error is `permission denied: Process.start`. When
entries match except for the directories, the error of the last one names the
path and the reason.

## Lifetime

A `Child` is a handle with one owner count. The runtime stops and reaps the
child when the last copy is released: at the latest when its scope ends, by
return, `?`, trap, `Cli.exit`, or cancellation by `Task.timeout` or a lost
`Task.select`. Shiki has no separate `Task.cancel`. The interpreter releases a
value at the end of its scope and Native Core after its last use, as for any
other handle. A child that is started and never mentioned again therefore
stops at once in a native program. A later `wait`, `kill` or `defer` that uses
the handle keeps it, and makes both behave alike. The handle exists before
the child, so no moment is left at which a cancellation could lose it.
`Task.timeout` around `wait` stops the child, as it does for `Process.spawn`.
A cancelled task runs its `defer` and `errdefer` and nothing else. It does not
get the error of the operation that was interrupted, so it cannot catch it and
go on. Native programs did not follow this in file reads, `Process.run`,
`Process.spawn` and `Signal.next` before.
Poll with `try_wait` to keep the child past a shorter limit.

A handler cannot run when the parent is killed by `SIGKILL` or crashes.
Every child therefore has a guard, a small process that is forked first and
holds one end of a pipe from the parent:

1. The guard moves to its own process group, blocks all signals, closes every
   file and socket of the program and reports that it is ready. Without that
   report no child is forked and the start fails.
2. The child becomes the leader of a new process group and tells the guard
   its ID before it executes the program. If the guard is gone, this fails and
   so does the start.
3. The guard kills the group when the parent is gone, or at the deadline if the
   child still runs. The end of the pipe shows that the parent is gone. The
   guard also looks twice a second, because a process that was forked at the
   same time may still hold the pipe.
4. The parent observes the end of the child with `waitid` and `WNOWAIT`. The
   zombie keeps the group ID reserved while the parent ends the rest of the
   group and the guard. Only then does it reap the child.

The deadline therefore also holds while the parent is stopped or busy.

A parent can die between the fork of the child and step 2. The guard therefore
does not leave on the death of the parent while it knows no child. It waits for
the ID, and then kills the group at once, or for the end of the pipe, which
means that no child will come.

An ended child is a zombie until it is reaped. Then its ID is free, and other
code in the parent may do that at any time. The guard learns of the end from
`pidfd_open` or `kqueue` and from then on signals nothing at the deadline. What
the child left in its group ends when the parent next looks, releases the
handle or exits normally. Until the deadline the guard also checks every 100
milliseconds that the ID still exists. If it does not and the parent is alive,
other code has reaped the child, and the guard leaves. If the parent dies
first, the guard still ends what the child left behind.

macOS signals a process group member by member from a list. A slow
`kill -9 -PGID` can still reach a guard that has moved away and reported, and
miss the child that the parent forked meanwhile. The guard is therefore
forked once more after the move and was never in the group of the parent. The
system adopts it, so its ID is not reserved and the parent dismisses it by
message instead of a signal. For the same reason a group is killed there until
nothing is left of it. Linux signals a group in one step.

Only an answer of `waitid` that names the child counts as its end. If other
code in the process has reaped it, its ID may belong to anyone. The parent
then ends the guard, signals nothing else and reports `process terminated
without exit code`. A start resets an ignored `SIGCHLD`, which would reap
every child this way.

`process deadline exceeded` says that the guard or the parent killed a child
that was still running. The guard notes it just before the kill, after it has
asked `pidfd_open` or `kqueue` whether the child runs. A child that killed
itself earlier is not reported this way, however late the program looks.

## Implementation

[jobs.c](../crates/shiki-rt/c/jobs.c) contains the start, the guard, the wait
and the path rules. The native runtime includes it and the interpreter
compiles the same file, so both have one definition of the parts on which the
security depends.

The type checker of the interpreter is frozen as the bootstrap seed and lists
every built-in operation, so `Process.start` cannot become one. The standard
module instead calls existing operations with names that no file or program
can have, because they start with NUL. `Fs.open_reader("\0process")` returns
an empty handle, which needs no grant and gives access to nothing.
`Process.spawn("\0start", ...)` starts a child into that handle and is the
only step that checks `starts`. `Io.read`, `Io.read_until` and `Io.close`
then mean `try_wait`, `wait` and `kill`. Other stream operations on the
handle are errors. A program that makes these calls itself gains nothing that
the module does not offer. This also keeps the Runtime, Slot and provider
ABIs and the compiler unchanged.

## Limits

* The permission of the operating system is the only limit on what the
  program itself does. As with `spawns`, grant only programs you trust.
* A descendant that leaves the process group, for example with `setsid`, is
  neither stopped nor waited for.
* Stopping is always `SIGKILL`. A program that needs to save its state has to
  do so on its own schedule.
* An argument is a path, not an open file. Whoever may write below `DIR` can
  replace the entry between the check and the moment the program opens it.
  Directories and output files do not have this gap.
* `file_limit` and `receive_limit` do not limit an output file. Only the free
  space does.
* Linux before 5.3 has no `pidfd_open`. A child that kills itself with
  `SIGKILL` and is first looked at after the deadline then counts as expired.
  The guard there signals the group of a zombie at the deadline, but not one
  whose ID is gone.
* No system call compares a process and signals its group in one step. A child
  that ends and is reaped by other code between the last check of the guard and
  its signal could in theory have passed on its ID. The gap is a few system
  calls at the deadline and at most 100 milliseconds when the parent dies, or
  500 without `pidfd_open`.
* When a child has ended, its parent has not looked since, and the parent is
  killed after the deadline, processes that the child left in its group stay.
* Between the comparison of a file and its removal after a failed start there
  is a moment in which another task could still replace it.
* A `wait` occupies one worker of the native task executor, as
  `Process.spawn` does. `try_wait` with `Task.sleep` does not.
* The guard shares the memory of the parent copy-on-write. Pages that the
  parent changes later are held twice until the child ends.
* Windows, WASI, JavaScript and the browser cannot start a child. WASI
  reports `SHK-B001` as for `Process.spawn`
  ([ADR 0358](0358-wasi-host-operations.md)).

## Tests

The same programs run on the interpreter
([process_start.rs](../crates/shiki-cli/tests/process_start.rs)) and on both
sides of a comparison with Native Core
([selfhost_process.rs](../crates/shiki-cli/tests/selfhost_process.rs)). They
cover 1 MiB of output, every path rule for each of the three uses, each way a
handle can end, policies on both sides of each limit, and a parent that is
killed by `SIGKILL`, alone and with its process group, and a cancelled task that catches the error
of its `wait`. After each run the
tests look for the process IDs of the child and of a process that it started.
[host_ops.c](../crates/shiki-rt/tests/host_ops.c) covers the same operations
under the sanitizers. It also kills the group of a parent at many moments of
a start, and the parent alone, also right after the fork and two seconds before
the child tells its ID. It takes a child away long before the deadline, just
before it and after it, and checks that its group is not signalled. It replaces
an output file before the rollback.
[async.rs](../crates/shiki-interpreter/tests/async.rs) checks policies that do
not come from a file.
