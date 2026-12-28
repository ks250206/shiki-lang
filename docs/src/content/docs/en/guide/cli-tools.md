---
title: Building CLI Tools
description: Define typed command-line arguments and help from structs, and handle subcommands, line-by-line stdin, concurrency, terminal styling, and shell completions.
---

## Parsing arguments into a struct

Save the following program as `greet.shiki`. `cli.parse()` inspects the expected return type `Args` and parses each field from the command line. Doc comments (`///`) immediately before the struct and its fields become help descriptions.

```shiki title="greet.shiki"
import std.cli as cli

/// Greet someone by name
@command(name = "greet", version = "1.0")
struct Args {
  /// Recipient to greet
  @arg(positional, default = "world")
  name: String,
  /// Number of greetings
  @arg(short = "n", long = "times", default = "1")
  times: Int,
  /// Verbosity level
  @arg(short = "v", count)
  verbose: Int,
}

async fn main() -> Result[Unit, String] effects { Async, Console } {
  let args: Args = await cli.parse()?
  if args.verbose > 0 {
    await cli.stderr("level " + args.verbose.to_string())?
  }
  if args.times < 1 {
    await cli.stderr("times must be at least 1")?
    await cli.exit(2)
  }
  for i in 0..<args.times {
    println("Hello, " + args.name)
  }
  Ok(())
}
```

```text title="Output"
Hello, world
```

Run it with the standard CLI interpreter. Arguments after the first `--` to `shiki run` are passed to the program. Inside the program's own arguments, a second `--` lets you pass positional values that begin with a hyphen.

```sh
shiki run greet.shiki -- --help
shiki run greet.shiki -- --version
shiki run greet.shiki -- -vv -n 2 Alice
shiki run greet.shiki -- --times=2 -- -team
```

`--help` and `--version` print to standard output and exit with code 0. Missing required arguments, unknown flags, and values that fail conversion are printed to standard error with exit code 2. For example, passing `--tims` suggests `--times`. Use `await cli.exit(code)` to exit with a status from 0 to 255; any registered [`defer`](../../../guide/generator/) cleanups run before the process exits.

## Defining argument fields

| Declaration | Accepted value |
| --- | --- |
| `@arg(positional) input: String` | Required positional argument |
| `@arg(short = "o", long = "output") output: Option[String]` | `-o out` or `--output out`; `None` when omitted |
| `@arg(short = "a", long = "all") all: Bool` | `true` when `-a` or `--all` is present |
| `@arg(short = "v", count) verbose: Int` | `-vv` yields `2`; defaults to `0`, capped at `255` |
| `@arg(long = "tag") tags: Array[String]` | Collects `--tag a --tag=b` in order; empty array when omitted |
| `@arg(long = "gain", default = "1.0") gain: F64` | Finite floating-point number; defaults to `1.0` |
| `@arg(long = "unit") unit: Scale` | One of `enum Scale { V, MilliV }`; allowed variants appear in help |

For an ordinary field without `short` or `long`, the flag name is derived from the field name by turning underscores into hyphens (for example, `output_file` becomes `--output-file`). Short flags can be bundled as `-abc`. `Int` is a signed 64-bit integer. Declare positional arguments in order: required fields first, then optional fields, then an array field.

An argument struct must be a plain struct with accessible fields—type parameters, `affine`, and `invariant` structs are not allowed. Field names and enum variants must be ASCII identifiers. `@command` names and long flags use ASCII letters, digits, `_`, and `-` without a leading `-`. When omitted, the command name is derived from the struct name and the version defaults to the running Shiki version.

### Environment variable fallbacks

Add `env = "GREET_TIMES"` to the `times` attribute and add the `Environment` effect to `main`. Save the following policy to `policy.json`:

```json title="policy.json"
{"environment":["GREET_TIMES"]}
```

```sh
GREET_TIMES=3 shiki run greet.shiki --policy policy.json -- Alice
```

Values are resolved in priority order: command-line flag, granted environment variable, then default value. If the variable is unset, the default is used. Reading an environment variable not listed in the policy returns an error. `--help` shows only the variable name, never its value.

## Subcommands and standard input

The repository's `examples/cli-tool.shiki` defines a `convert` subcommand for voltage conversion and a `stats` subcommand that averages values read from standard input.

```sh
shiki run examples/cli-tool.shiki -- convert --help
shiki run examples/cli-tool.shiki -- -v convert -j 2 1.25 -0.5 0.2
printf '1.5\n2.5\n' | shiki run examples/cli-tool.shiki -- stats
```

`convert` prints `[1250, -500, 200]` and `stats` prints `2`. Attach `@arg(subcommand)` to a field typed as `enum Command { Convert(ConvertArgs), Stats }` to dispatch subcommands. You can nest subcommands by adding another `@arg(subcommand)` field inside `ConvertArgs`, or use `Option[Command]` to make the subcommand optional.

`(await cli.read_line())?` returns `Some(line)` one line at a time with line endings stripped, and `None` at EOF. An empty line returns `Some("")`. Normally, run without `--stdin`: input has no total size cap and only one line is held in memory at a time. When `--stdin` is passed, `cli.read_line()` reads from the pre-buffered `Cli.stdin()` input, which is subject to the 4 MiB limit.

### Dynamic batch concurrency

<span id="件数が実行時に決まる処理"></span>

`await Task.all(items, limit, worker)` invokes a unary named `async fn` for each element of an array. You can also pass an inline closure whose body is a single async call, such as `fn(x) { convert(x, unit) }` (see [Writing workers as closures](../concurrency/#writing-workers-as-closures)). `limit` is between `1` and `32`: at most `limit` items run concurrently per batch, and the next batch starts once the current batch completes. Both return values and standard output preserve input order. An empty array returns an empty array.

```shiki
async fn square(x: Int) -> Int effects { Async } {
  x * x
}

async fn main() effects { Async, Console } {
  let numbers = [3, 1, 4, 2, 5]
  println(await Task.all(numbers, 2, square))
}
```

```text title="Output"
[9, 1, 16, 4, 25]
```

As with `Task.join`, any effects used by the worker must also be declared by the caller. A trap or assertion failure cancels the remaining tasks in the group, whereas `Err` values are collected as ordinary results. Wrap the call with `await Task.timeout(5000, Task.all(numbers, 2, square))` to put a deadline on the whole batch.

### Terminal helpers

`(await cli.is_terminal("stdout"))?` and `(await cli.is_terminal("stderr"))?` report whether the given stream is attached to a terminal. `println((await cli.color("Done", "green"))?)` adds ANSI color only when standard output is a terminal and `NO_COLOR` is unset or empty. Supported colors are `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, and `white`. `(await cli.progress(3, 10, "Converting"))?` updates an in-place progress indicator only when standard error is a terminal.

## Shell completions

Pass a shell name to `--completions`. The generated script uses the name declared in `@command(name = "voltage", ...)`. The following example wraps `examples/cli-tool.shiki` in a Bash function named `voltage`:

```sh
voltage() { shiki run examples/cli-tool.shiki -- "$@"; }
voltage --completions bash > voltage.bash
source voltage.bash
voltage --completions zsh > _voltage
voltage --completions fish > voltage.fish
```

For Zsh, place `_voltage` in a directory on your `fpath`; for Fish, place `voltage.fish` in `~/.config/fish/completions/`, and make sure `voltage` is available as a command or function in that shell.
